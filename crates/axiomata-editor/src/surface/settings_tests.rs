//! The cases of Axiomata-OS `fileapp/editorSettings.test.ts` that are about the file (the store and the font menu
//! stay with a view).

use serde_json::json;

use super::*;

fn parse(raw: &Value) -> EditorSettings {
    EditorSettings::parse(raw)
}

#[test]
fn the_window_font_size_is_larger_by_default_and_used_when_missing() {
    let d = EditorSettings::default();
    assert_eq!(d.panel_font_size, 16);
    assert!(d.panel_font_size > d.font_size);
    assert_eq!(parse(&json!({ "fontSize": 20 })).panel_font_size, 16);
}

#[test]
fn the_font_size_keeps_its_bounds() {
    assert_eq!(EditorSettings::default().font_size, 14);
    assert_eq!(parse(&json!({ "fontSize": 8 })).font_size, 9);
    assert_eq!(parse(&json!({ "fontSize": 33 })).font_size, 32);
}

#[test]
fn the_window_font_size_is_clamped_rounded_and_defaulted() {
    for (given, want) in [(9, 10), (-3, 10), (41, 40), (1000, 40), (10, 10), (40, 40)] {
        assert_eq!(
            parse(&json!({ "panelFontSize": given })).panel_font_size,
            want
        );
    }
    for bad in [json!("18"), json!(null), json!(true), json!({}), json!([])] {
        assert_eq!(parse(&json!({ "panelFontSize": bad })).panel_font_size, 16);
    }
    assert_eq!(parse(&json!({ "panelFontSize": 18.4 })).panel_font_size, 18);
    assert_eq!(parse(&json!({ "panelFontSize": 18.5 })).panel_font_size, 19);
}

#[test]
fn the_window_font_size_steps_and_stops_at_its_bounds() {
    assert_eq!(EditorSettings::panel_font_size_up(16), 17);
    assert_eq!(EditorSettings::panel_font_size_down(16), 15);
    assert_eq!(EditorSettings::panel_font_size_up(40), 40);
    assert_eq!(EditorSettings::panel_font_size_down(10), 10);
    assert_eq!(EditorSettings::panel_font_size_up(39), 40);
    assert_eq!(EditorSettings::panel_font_size_down(11), 10);
}

#[test]
fn format_on_save_is_on_and_a_listed_language_is_saved_as_it_is() {
    let d = parse(&json!({}));
    assert!(d.formats_on_save(Some("rust")));
    assert!(!d.formats_on_save(None));
    let except =
        parse(&json!({ "formatOnSaveExcept": [" Markdown", "python", "python", 3, "bad id!"] }));
    assert_eq!(except.format_on_save_except, ["markdown", "python"]);
    assert!(!except.formats_on_save(Some("markdown")));
    assert!(!parse(&json!({ "formatOnSave": false })).formats_on_save(Some("rust")));
    assert_eq!(language_list(Some(&json!("x"))), Vec::<String>::new());
}

#[test]
fn an_empty_or_broken_file_is_all_defaults() {
    let d = EditorSettings::default();
    assert_eq!(parse(&json!({})), d);
    assert_eq!(parse(&json!(null)), d);
    assert_eq!(parse(&json!("nonsense")), d);
}

#[test]
fn good_fields_stay_and_bad_ones_are_replaced_one_by_one() {
    let s = parse(&json!({
        "fontFamily": "Fira Code",
        "fontWeight": 250,
        "fontSize": 99,
        "lineNumbers": "roman",
        "autosave": "delay",
        "mode": "vi",
        "ligatures": "yes",
    }));
    assert_eq!(s.font_family, "Fira Code");
    assert_eq!(s.font_weight, 300);
    assert_eq!(s.font_size, 32);
    assert_eq!(s.line_numbers, LineNumbers::Hybrid);
    assert_eq!(s.autosave, Autosave::Delay);
    assert_eq!(s.mode, EditorMode::Vi);
    assert!(s.ligatures);
}

#[test]
fn an_installed_fonts_name_stays_but_one_that_could_break_out_is_refused() {
    assert_eq!(
        parse(&json!({ "fontFamily": "Comic Sans MS" })).font_family,
        "Comic Sans MS"
    );
    for bad in [
        "Evil\"; x".to_owned(),
        ".SF NS".to_owned(),
        String::new(),
        "a\\b".to_owned(),
        "x".repeat(129),
    ] {
        assert_eq!(
            parse(&json!({ "fontFamily": bad })).font_family,
            "JetBrains Mono"
        );
    }
}

#[test]
fn vi_clipboard_is_shared_unless_the_file_says_separate() {
    assert_eq!(parse(&json!({})).vi_clipboard, ViClipboard::Shared);
    assert_eq!(
        parse(&json!({ "viClipboard": "separate" })).vi_clipboard,
        ViClipboard::Separate
    );
    for bad in [json!("nonsense"), json!(null), json!(1)] {
        assert_eq!(
            parse(&json!({ "viClipboard": bad })).vi_clipboard,
            ViClipboard::Shared
        );
    }
}

#[test]
fn the_cursor_glide_takes_the_names_saved_before_k8_and_icons_their_styles() {
    assert_eq!(
        EditorSettings::default().cursor_animation,
        CursorAnimation::Strong
    );
    for (given, want) in [
        ("trail", CursorAnimation::Strong),
        ("glide", CursorAnimation::Subtle),
        ("off", CursorAnimation::Off),
        ("wild", CursorAnimation::Strong),
    ] {
        assert_eq!(
            parse(&json!({ "cursorAnimation": given })).cursor_animation,
            want
        );
    }
    assert_eq!(EditorSettings::default().file_icons, FileIcons::Catppuccin);
    assert_eq!(
        parse(&json!({ "fileIcons": "jetbrains" })).file_icons,
        FileIcons::Jetbrains
    );
    assert_eq!(
        parse(&json!({ "fileIcons": "emoji" })).file_icons,
        FileIcons::Catppuccin
    );
}

#[test]
fn minimap_and_sticky_scroll_are_on_and_switch_off_each_on_its_own() {
    let d = parse(&json!({}));
    assert!(d.minimap && d.sticky_scroll);
    let s = parse(&json!({ "minimap": false }));
    assert!(!s.minimap && s.sticky_scroll);
    let s = parse(&json!({ "stickyScroll": false }));
    assert!(s.minimap && !s.sticky_scroll);
    let s = parse(&json!({ "minimap": "no", "stickyScroll": 0 }));
    assert!(s.minimap && s.sticky_scroll);
}

#[test]
fn an_editor_theme_is_kept_only_when_it_is_known() {
    assert_eq!(
        parse(&json!({ "editorTheme": "nord" })).editor_theme,
        "nord"
    );
    assert_eq!(
        parse(&json!({ "editorTheme": "neon" })).editor_theme,
        FOLLOW_APP_THEME
    );
}

#[test]
fn the_file_written_reads_back_the_same_with_its_version() {
    let s = parse(&json!({
        "mode": "vi",
        "fontFamily": "Iosevka",
        "lineHeight": 1.25,
        "lineNumbers": "relative",
        "indentKind": "tabs",
        "fileIcons": "none",
        "editorTheme": "dracula",
        "formatOnSaveExcept": ["markdown"],
    }));
    let json = s.to_json();
    assert_eq!(json["version"], json!(SETTINGS_VERSION));
    assert_eq!(json["mode"], json!("vi"));
    assert_eq!(json["lineNumbers"], json!("relative"));
    assert_eq!(json["indentKind"], json!("tabs"));
    assert_eq!(parse(&json), s);
}

#[test]
fn a_pane_wraps_prose_and_code_by_their_own_switch() {
    let s = parse(&json!({ "tabSize": 2, "lineNumbers": "absolute", "bracketColors": false }));
    let prose = s.pane_options("notes/README.md");
    assert!(prose.wrap);
    let code = s.pane_options("src/main.rs");
    assert!(!code.wrap);
    assert_eq!(code.tab_size, 2);
    assert_eq!(code.gutter, GutterMode::Absolute);
    assert!(!code.brackets);
    let tabs = parse(&json!({ "indentKind": "tabs", "indentSize": 8 })).indent_fallback();
    assert_eq!(tabs.kind, IndentKind::Tabs);
    assert_eq!(tabs.size, 8);
}
