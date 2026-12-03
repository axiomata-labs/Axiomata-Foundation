//! The editor's preferences (Axiomata-OS `fileapp/editorSettings.ts`, D6, F12; Lohe `lohe.md` L3d-6), in the very
//! shape of Axiomata's `editor-settings.json`, so Lohe's import copies the file as it is.
//!
//! [`EditorSettings::parse`] reads whatever a file holds: every field it understands and finds good is kept, every
//! other one falls back to its default on its own, so a hand-edited or older file never breaks the editor. Where the
//! file lives, and reading and writing it, is the host's.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::detect::{Indent, IndentKind};
use crate::layout::{GlideStrength, GutterMode};

use super::frame::CursorShape;
use super::pane::PaneOptions;

/// The version written into the file beside the fields.
pub const SETTINGS_VERSION: u32 = 1;

/// The bounds of the floating file window's text size, wider at the top than the editor's 9–32, for reading.
pub const PANEL_FONT_SIZE: (u32, u32) = (10, 40);

/// The editor themes a file may name besides [`FOLLOW_APP_THEME`] (Axiomata's `core/editorThemes.ts`); Lohe follows
/// its Schimmer theme for now (L3d-8) and only keeps the choice.
pub const EDITOR_THEMES: [&str; 13] = [
    "catppuccin-mocha",
    "catppuccin-macchiato",
    "catppuccin-frappe",
    "catppuccin-latte",
    "catppuccin-espresso",
    "tokyo-night",
    "github-dark",
    "github-light",
    "rose-pine",
    "gruvbox-dark",
    "nord",
    "dracula",
    "one-dark",
];

/// The editor theme that takes its colours from the app's theme.
pub const FOLLOW_APP_THEME: &str = "follow";

/// Mac-style keys, or Vi (ED3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorMode {
    /// The normal key map.
    #[default]
    Normal,
    /// Vi.
    Vi,
}

/// Whether Vi's unnamed register is the system clipboard (D17, V4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViClipboard {
    /// The same.
    #[default]
    Shared,
    /// Kept apart.
    Separate,
}

/// How the gutter numbers lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LineNumbers {
    /// Every line its own number.
    Absolute,
    /// Every line its distance from the cursor's.
    Relative,
    /// The cursor's line absolute, the others relative.
    #[default]
    Hybrid,
}

impl LineNumbers {
    /// The gutter's numbering.
    #[must_use]
    pub const fn gutter(self) -> GutterMode {
        match self {
            Self::Absolute => GutterMode::Absolute,
            Self::Relative => GutterMode::Relative,
            Self::Hybrid => GutterMode::Hybrid,
        }
    }
}

/// Indentation for a file that shows none (F11).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IndentChoice {
    /// Spaces.
    #[default]
    Spaces,
    /// Tabs.
    Tabs,
}

/// When the editor saves by itself (F9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Autosave {
    /// Never.
    #[default]
    Off,
    /// A second after the last change.
    Delay,
    /// When the view is left.
    Leave,
}

/// The cursor's glide (editor-look K8).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorAnimation {
    /// None.
    Off,
    /// Short, without a smear.
    Subtle,
    /// Longer the farther, smeared.
    #[default]
    Strong,
}

/// The file tree's icons (editor-look K5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileIcons {
    /// Catppuccin's.
    #[default]
    Catppuccin,
    /// GitHub's Octicons.
    Octicons,
    /// `JetBrains`' own.
    Jetbrains,
    /// One colour.
    Mono,
    /// None.
    None,
}

/// The editor's preferences; every field as Axiomata's file names it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the file's own switches, one each"
)]
pub struct EditorSettings {
    /// Mac keys or Vi.
    pub mode: EditorMode,
    /// Vi's unnamed register and the clipboard.
    pub vi_clipboard: ViClipboard,
    /// The editor's font: a bundled one or one installed.
    pub font_family: String,
    /// 100–900 in hundreds; drawn with the nearest real face (F13).
    pub font_weight: u32,
    /// Points, 9–32.
    pub font_size: u32,
    /// The floating file window's own text size, [`PANEL_FONT_SIZE`].
    pub panel_font_size: u32,
    /// A row's height as a multiple of the font size, 1–2.5.
    pub line_height: f64,
    /// Ligatures in the font.
    pub ligatures: bool,
    /// The gutter's numbering.
    pub line_numbers: LineNumbers,
    /// Soft wrap for prose files (`.md`, `.txt`) …
    pub wrap_prose: bool,
    /// … and for everything else (F6).
    pub wrap_code: bool,
    /// Indentation for a file that shows none (F11).
    pub indent_kind: IndentChoice,
    /// Its width, 1–8.
    pub indent_size: u32,
    /// The width a tab is drawn with, 1–8.
    pub tab_size: u32,
    /// When the editor saves by itself.
    pub autosave: Autosave,
    /// The cursor's glide.
    pub cursor_animation: CursorAnimation,
    /// Jumps scroll smoothly.
    pub smooth_scroll: bool,
    /// The cursor's line is tinted.
    pub current_line: bool,
    /// Guides at every indentation level.
    pub indent_guides: bool,
    /// Bracket pairs coloured by depth.
    pub bracket_colors: bool,
    /// A faint glow on the cursor and its line number.
    pub glow: bool,
    /// Folding slides the lines below.
    pub fold_animation: bool,
    /// The minimap beside the text.
    pub minimap: bool,
    /// The headers of the blocks around the top line stay pinned.
    pub sticky_scroll: bool,
    /// A line's worst language-server message also after its text.
    pub diagnostics_inline: bool,
    /// Saving formats the file first.
    pub format_on_save: bool,
    /// The file tree's icons.
    pub file_icons: FileIcons,
    /// [`FOLLOW_APP_THEME`] or one of [`EDITOR_THEMES`].
    pub editor_theme: String,
    /// Languages (editor ids) saved as they are.
    pub format_on_save_except: Vec<String>,
}

impl Default for EditorSettings {
    /// F12's defaults, confirmed by the owner.
    fn default() -> Self {
        Self {
            mode: EditorMode::Normal,
            vi_clipboard: ViClipboard::Shared,
            font_family: "JetBrains Mono".to_owned(),
            font_weight: 400,
            font_size: 14,
            panel_font_size: 16,
            line_height: 1.5,
            ligatures: true,
            line_numbers: LineNumbers::Hybrid,
            wrap_prose: true,
            wrap_code: false,
            indent_kind: IndentChoice::Spaces,
            indent_size: 4,
            tab_size: 4,
            autosave: Autosave::Off,
            cursor_animation: CursorAnimation::Strong,
            smooth_scroll: true,
            current_line: true,
            indent_guides: true,
            bracket_colors: true,
            glow: true,
            fold_animation: true,
            minimap: true,
            sticky_scroll: true,
            diagnostics_inline: false,
            format_on_save: true,
            file_icons: FileIcons::Catppuccin,
            editor_theme: FOLLOW_APP_THEME.to_owned(),
            format_on_save_except: Vec::new(),
        }
    }
}

/// Whether a font family's name is safe to hand on: not empty, at most 128 bytes, not a hidden system face, no
/// control character and nothing that could break out of a style.
#[must_use]
pub fn usable_family_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | '\\' | ';' | '{' | '}' | '<' | '>'))
}

/// A list of language ids: strings only, trimmed, lower-case, no doubles, only `a-z 0-9 _ + -`.
#[must_use]
pub fn language_list(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for id in items.iter().filter_map(Value::as_str) {
        let id = id.trim().to_lowercase();
        let good = !id.is_empty()
            && id.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '+' | '-')
            });
        if good && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// A finite number clamped into `min..=max`, or `None`.
fn number(value: Option<&Value>, min: f64, max: f64) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n.clamp(min, max))
}

/// A whole number, rounded half up as the TypeScript file did, within the bounds.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped into small positive bounds first"
)]
fn whole(value: Option<&Value>, min: u32, max: u32, fallback: u32) -> u32 {
    number(value, f64::from(min), f64::from(max)).map_or(fallback, |n| n.round() as u32)
}

fn boolean(value: Option<&Value>, fallback: bool) -> bool {
    value.and_then(Value::as_bool).unwrap_or(fallback)
}

/// The string `value` holds, mapped by `pick`, or `fallback`.
fn choice<T>(value: Option<&Value>, fallback: T, pick: impl Fn(&str) -> Option<T>) -> T {
    value
        .and_then(Value::as_str)
        .and_then(pick)
        .unwrap_or(fallback)
}

impl EditorSettings {
    /// The settings a file's JSON holds, every missing or bad field defaulted on its own.
    #[must_use]
    pub fn parse(raw: &Value) -> Self {
        let empty = Map::new();
        let r = raw.as_object().unwrap_or(&empty);
        let d = Self::default();
        let get = |key: &str| r.get(key);
        Self {
            mode: choice(get("mode"), d.mode, |s| match s {
                "normal" => Some(EditorMode::Normal),
                "vi" => Some(EditorMode::Vi),
                _ => None,
            }),
            vi_clipboard: choice(get("viClipboard"), d.vi_clipboard, |s| match s {
                "shared" => Some(ViClipboard::Shared),
                "separate" => Some(ViClipboard::Separate),
                _ => None,
            }),
            font_family: get("fontFamily")
                .and_then(Value::as_str)
                .filter(|name| usable_family_name(name))
                .map_or(d.font_family, str::to_owned),
            font_weight: whole(get("fontWeight").map(hundreds).as_ref(), 1, 9, 4) * 100,
            font_size: whole(get("fontSize"), 9, 32, d.font_size),
            panel_font_size: whole(
                get("panelFontSize"),
                PANEL_FONT_SIZE.0,
                PANEL_FONT_SIZE.1,
                d.panel_font_size,
            ),
            line_height: number(get("lineHeight"), 1.0, 2.5).unwrap_or(d.line_height),
            ligatures: boolean(get("ligatures"), d.ligatures),
            line_numbers: choice(get("lineNumbers"), d.line_numbers, |s| match s {
                "absolute" => Some(LineNumbers::Absolute),
                "relative" => Some(LineNumbers::Relative),
                "hybrid" => Some(LineNumbers::Hybrid),
                _ => None,
            }),
            wrap_prose: boolean(get("wrapProse"), d.wrap_prose),
            wrap_code: boolean(get("wrapCode"), d.wrap_code),
            indent_kind: choice(get("indentKind"), d.indent_kind, |s| match s {
                "spaces" => Some(IndentChoice::Spaces),
                "tabs" => Some(IndentChoice::Tabs),
                _ => None,
            }),
            indent_size: whole(get("indentSize"), 1, 8, d.indent_size),
            tab_size: whole(get("tabSize"), 1, 8, d.tab_size),
            autosave: choice(get("autosave"), d.autosave, |s| match s {
                "off" => Some(Autosave::Off),
                "delay" => Some(Autosave::Delay),
                "leave" => Some(Autosave::Leave),
                _ => None,
            }),
            // Saved before K8 as "glide" / "trail": the same two steps, renamed.
            cursor_animation: choice(get("cursorAnimation"), d.cursor_animation, |s| match s {
                "off" => Some(CursorAnimation::Off),
                "subtle" | "glide" => Some(CursorAnimation::Subtle),
                "strong" | "trail" => Some(CursorAnimation::Strong),
                _ => None,
            }),
            smooth_scroll: boolean(get("smoothScroll"), d.smooth_scroll),
            current_line: boolean(get("currentLine"), d.current_line),
            indent_guides: boolean(get("indentGuides"), d.indent_guides),
            bracket_colors: boolean(get("bracketColors"), d.bracket_colors),
            glow: boolean(get("glow"), d.glow),
            fold_animation: boolean(get("foldAnimation"), d.fold_animation),
            minimap: boolean(get("minimap"), d.minimap),
            sticky_scroll: boolean(get("stickyScroll"), d.sticky_scroll),
            diagnostics_inline: boolean(get("diagnosticsInline"), d.diagnostics_inline),
            format_on_save: boolean(get("formatOnSave"), d.format_on_save),
            file_icons: choice(get("fileIcons"), d.file_icons, |s| match s {
                "catppuccin" => Some(FileIcons::Catppuccin),
                "octicons" => Some(FileIcons::Octicons),
                "jetbrains" => Some(FileIcons::Jetbrains),
                "mono" => Some(FileIcons::Mono),
                "none" => Some(FileIcons::None),
                _ => None,
            }),
            editor_theme: get("editorTheme")
                .and_then(Value::as_str)
                .filter(|id| EDITOR_THEMES.contains(id))
                .map_or(d.editor_theme, str::to_owned),
            format_on_save_except: language_list(get("formatOnSaveExcept")),
        }
    }

    /// The settings as the file holds them, with [`SETTINGS_VERSION`].
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Map::new()));
        if let Value::Object(map) = &mut value {
            map.insert("version".to_owned(), Value::from(SETTINGS_VERSION));
        }
        value
    }

    /// Whether saving a file in `language` formats it first (L14).
    #[must_use]
    pub fn formats_on_save(&self, language: Option<&str>) -> bool {
        self.format_on_save
            && language.is_some_and(|l| !self.format_on_save_except.iter().any(|e| e == l))
    }

    /// The indentation for a file that shows none.
    #[must_use]
    pub fn indent_fallback(&self) -> Indent {
        Indent {
            kind: match self.indent_kind {
                IndentChoice::Spaces => IndentKind::Spaces,
                IndentChoice::Tabs => IndentKind::Tabs,
            },
            size: self.indent_size as usize,
        }
    }

    /// How a pane on `file_name` lays it out: prose wraps by `wrap_prose`, everything else by `wrap_code`.
    #[must_use]
    pub fn pane_options(&self, file_name: &str) -> PaneOptions {
        let prose = file_name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt")
        });
        PaneOptions {
            wrap: if prose {
                self.wrap_prose
            } else {
                self.wrap_code
            },
            tab_size: self.tab_size as usize,
            gutter: self.line_numbers.gutter(),
            brackets: self.bracket_colors,
            cursor: CursorShape::Bar,
            folding: true,
            sticky: self.sticky_scroll,
            guides: self.indent_guides,
            minimap: self.minimap,
            inline_problems: self.diagnostics_inline,
            vi: self.mode == EditorMode::Vi,
            glide: match self.cursor_animation {
                CursorAnimation::Off => None,
                CursorAnimation::Subtle => Some(GlideStrength::Subtle),
                CursorAnimation::Strong => Some(GlideStrength::Strong),
            },
        }
    }

    /// The window text size one step larger; at the bound it stays.
    #[must_use]
    pub fn panel_font_size_up(size: u32) -> u32 {
        (size + 1).clamp(PANEL_FONT_SIZE.0, PANEL_FONT_SIZE.1)
    }

    /// The window text size one step smaller; at the bound it stays.
    #[must_use]
    pub fn panel_font_size_down(size: u32) -> u32 {
        size.saturating_sub(1)
            .clamp(PANEL_FONT_SIZE.0, PANEL_FONT_SIZE.1)
    }
}

/// A weight as hundreds, for rounding to the nearest hundred.
fn hundreds(value: &Value) -> Value {
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .map_or(Value::Null, |n| Value::from(n / 100.0))
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
