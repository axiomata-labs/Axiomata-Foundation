//! The cases of Axiomata-OS `editor/keymap.test.ts` and `fileapp/editorKeys.test.ts`, one for one.
#![allow(
    clippy::unnecessary_wraps,
    reason = "the helpers build what `key_action` returns, an Option"
)]

use super::*;

fn key(k: &str) -> KeyInput {
    KeyInput::new(k)
}

fn meta(mut k: KeyInput) -> KeyInput {
    k.meta = true;
    k
}

fn alt(mut k: KeyInput) -> KeyInput {
    k.alt = true;
    k
}

fn shift(mut k: KeyInput) -> KeyInput {
    k.shift = true;
    k
}

fn ctrl(mut k: KeyInput) -> KeyInput {
    k.ctrl = true;
    k
}

fn code(mut k: KeyInput, code: &str) -> KeyInput {
    k.code = Some(code.to_owned());
    k
}

fn key_code(mut k: KeyInput, n: u32) -> KeyInput {
    k.key_code = Some(n);
    k
}

fn cmd(c: Command) -> Option<KeyAction> {
    Some(KeyAction::Command(c))
}

fn mv(motion: Motion, extend: bool) -> Option<KeyAction> {
    cmd(Command::Move { motion, extend })
}

fn eff(e: Effect) -> Option<KeyAction> {
    Some(KeyAction::Effect(e))
}

#[test]
fn maps_arrows_with_option_command_and_shift() {
    assert_eq!(key_action(&key("ArrowLeft")), mv(Motion::CharLeft, false));
    assert_eq!(
        key_action(&shift(alt(key("ArrowLeft")))),
        mv(Motion::WordLeft, true)
    );
    assert_eq!(
        key_action(&meta(key("ArrowRight"))),
        mv(Motion::LineEnd, false)
    );
    assert_eq!(
        key_action(&shift(meta(key("ArrowUp")))),
        mv(Motion::DocStart, true)
    );
}

#[test]
fn moves_and_duplicates_lines_with_option_arrows() {
    assert_eq!(
        key_action(&alt(key("ArrowUp"))),
        cmd(Command::MoveLines(Dir::Up))
    );
    assert_eq!(
        key_action(&shift(alt(key("ArrowDown")))),
        cmd(Command::DuplicateLines(Dir::Down))
    );
}

#[test]
fn maps_the_deletion_keys() {
    assert_eq!(
        key_action(&meta(key("Backspace"))),
        cmd(Command::DeleteBackward(BackUnit::Line))
    );
    assert_eq!(
        key_action(&alt(key("Backspace"))),
        cmd(Command::DeleteBackward(BackUnit::Word))
    );
    assert_eq!(
        key_action(&key("Delete")),
        cmd(Command::DeleteForward(ForwardUnit::Char))
    );
}

#[test]
fn maps_the_command_shortcuts_by_the_letter_printed_on_the_key() {
    assert_eq!(key_action(&meta(key("z"))), cmd(Command::Undo));
    assert_eq!(key_action(&shift(meta(key("Z")))), cmd(Command::Redo));
    assert_eq!(key_action(&meta(key("s"))), eff(Effect::Save));
    assert_eq!(key_action(&meta(key("v"))), eff(Effect::Paste));
    assert_eq!(
        key_action(&shift(meta(key("V")))),
        eff(Effect::TogglePreview)
    );
    assert_eq!(key_action(&meta(key("l"))), cmd(Command::SelectLine));
    assert_eq!(
        key_action(&shift(meta(key("/")))),
        cmd(Command::ToggleComment)
    );
}

#[test]
fn toggles_wrapping_with_option_z_which_types_omega_on_a_mac() {
    assert_eq!(key_action(&alt(key("Ω"))), eff(Effect::ToggleWrap));
    assert_eq!(key_action(&alt(key("z"))), eff(Effect::ToggleWrap));
    assert_eq!(key_action(&key("Ω")), None);
    // A layout where ⌥Z is a dead key (¨): only the key code tells it apart.
    assert_eq!(
        key_action(&key_code(alt(key("Dead")), 90)),
        eff(Effect::ToggleWrap)
    );
    assert_eq!(key_action(&key_code(alt(key("Dead")), 85)), None);
}

#[test]
fn leaves_plain_typing_control_and_unknown_command_keys_alone() {
    assert_eq!(key_action(&key("a")), None);
    assert_eq!(key_action(&shift(key("ä"))), None);
    assert_eq!(key_action(&ctrl(key("a"))), None);
    assert_eq!(key_action(&meta(key("k"))), None);
    assert_eq!(key_action(&meta(key("w"))), None);
}

#[test]
fn maps_tab_shift_tab_and_return() {
    assert_eq!(key_action(&key("Tab")), cmd(Command::Indent));
    assert_eq!(key_action(&shift(key("Tab"))), cmd(Command::Outdent));
    assert_eq!(key_action(&key("Enter")), cmd(Command::Newline));
}

#[test]
fn binds_the_keys_of_more_cursors() {
    assert_eq!(
        key_action(&meta(alt(key("ArrowUp")))),
        cmd(Command::AddCursorVertical(Dir::Up))
    );
    assert_eq!(
        key_action(&meta(alt(key("ArrowDown")))),
        cmd(Command::AddCursorVertical(Dir::Down))
    );
    assert_eq!(key_action(&meta(key("d"))), cmd(Command::AddNextOccurrence));
    assert_eq!(key_action(&meta(key("u"))), cmd(Command::RemoveLastCursor));
    assert_eq!(
        key_action(&shift(meta(key("l")))),
        cmd(Command::SelectAllOccurrences)
    );
    assert_eq!(key_action(&meta(key("l"))), cmd(Command::SelectLine));
    assert_eq!(key_action(&key("Escape")), cmd(Command::SingleCursor));
    // ⌥↑ still moves the line.
    assert_eq!(
        key_action(&alt(key("ArrowUp"))),
        cmd(Command::MoveLines(Dir::Up))
    );
}

#[test]
fn maps_the_find_bar_keys() {
    assert_eq!(find_key_action(&meta(key("f"))), Some(FindEffect::Find));
    assert_eq!(
        find_key_action(&alt(meta(key("ƒ")))),
        Some(FindEffect::FindReplace)
    );
    // A layout where ⌥F is something else: the key code still says F.
    assert_eq!(
        find_key_action(&key_code(alt(meta(key("Dead"))), 70)),
        Some(FindEffect::FindReplace)
    );
    assert_eq!(find_key_action(&meta(key("g"))), Some(FindEffect::FindNext));
    assert_eq!(
        find_key_action(&shift(meta(key("G")))),
        Some(FindEffect::FindPrevious)
    );
    assert_eq!(
        find_key_action(&meta(key("e"))),
        Some(FindEffect::UseSelectionForFind)
    );
    assert_eq!(
        key_action(&meta(key("f"))),
        eff(Effect::Find(FindEffect::Find))
    );
}

#[test]
fn leaves_shift_command_f_to_the_project_search_and_plain_letters_to_typing() {
    assert_eq!(find_key_action(&shift(meta(key("F")))), None);
    assert_eq!(find_key_action(&key("f")), None);
    assert_eq!(find_key_action(&ctrl(meta(key("f")))), None);
}

#[test]
fn leaves_every_other_option_command_combination_alone() {
    assert_eq!(find_key_action(&alt(meta(key("g")))), None);
    assert_eq!(find_key_action(&alt(meta(key("e")))), None);
    assert_eq!(find_key_action(&shift(meta(key("E")))), None);
}

fn fold(k: &str) -> KeyInput {
    alt(meta(key(k)))
}

#[test]
fn reads_the_fold_keys_as_typed_and_as_option_turns_them_on_a_us_layout() {
    assert_eq!(fold_key_action(&fold("[")), Some(FoldKey::Fold));
    assert_eq!(fold_key_action(&fold("“")), Some(FoldKey::Fold));
    assert_eq!(fold_key_action(&fold("‘")), Some(FoldKey::Unfold));
    assert_eq!(fold_key_action(&fold("º")), Some(FoldKey::FoldAll));
    assert_eq!(fold_key_action(&fold("∆")), Some(FoldKey::UnfoldAll));
}

#[test]
fn recognises_the_physical_fold_key_when_the_layout_puts_something_else_there() {
    assert_eq!(
        fold_key_action(&code(fold("ü"), "BracketLeft")),
        Some(FoldKey::Fold)
    );
    assert_eq!(
        fold_key_action(&code(fold("+"), "BracketRight")),
        Some(FoldKey::Unfold)
    );
}

#[test]
fn a_fold_key_needs_option_command_and_nothing_else() {
    assert_eq!(fold_key_action(&meta(key("["))), None);
    assert_eq!(fold_key_action(&shift(fold("["))), None);
    assert_eq!(fold_key_action(&ctrl(fold("j"))), None);
    assert_eq!(fold_key_action(&fold("x")), None);
}

#[test]
fn reads_a_capital_j_as_unfold_all_and_needs_command_as_well_as_option() {
    assert_eq!(fold_key_action(&fold("J")), Some(FoldKey::UnfoldAll));
    assert_eq!(fold_key_action(&code(alt(key("[")), "BracketLeft")), None);
}

// ---- off the Mac (`editorKeys.test.ts`) ----

fn other(k: &KeyInput) -> KeyInput {
    editor_key_input(k, Held::default(), Platform::Other, false)
}

fn other_vi(k: &KeyInput) -> KeyInput {
    editor_key_input(k, Held::default(), Platform::Other, true)
}

fn mods(k: &KeyInput) -> (bool, bool, bool, bool) {
    (k.meta, k.alt, k.shift, k.ctrl)
}

#[test]
fn on_the_mac_the_press_goes_over_untouched() {
    let press = code(key_code(shift(meta(key("ArrowLeft"))), 37), "ArrowLeft");
    assert_eq!(
        editor_key_input(&press, Held::default(), Platform::Mac, false),
        press
    );
    let c = editor_key_input(
        &ctrl(key("ArrowLeft")),
        Held::default(),
        Platform::Mac,
        false,
    );
    assert_eq!(mods(&c), (false, false, false, true));
}

#[test]
fn off_the_mac_control_moves_and_deletes_by_words_not_lines() {
    assert_eq!(
        mods(&other(&ctrl(key("ArrowLeft")))),
        (false, true, false, false)
    );
    assert_eq!(
        mods(&other(&shift(ctrl(key("ArrowRight"))))),
        (false, true, true, false)
    );
    assert_eq!(
        mods(&other(&ctrl(key("Backspace")))),
        (false, true, false, false)
    );
    assert_eq!(
        mods(&other(&ctrl(key("Delete")))),
        (false, true, false, false)
    );
}

#[test]
fn off_the_mac_control_home_and_end_go_to_the_documents_ends() {
    assert_eq!(
        mods(&other(&ctrl(key("Home")))),
        (true, false, false, false)
    );
    assert_eq!(mods(&other(&ctrl(key("End")))), (true, false, false, false));
}

#[test]
fn off_the_mac_home_end_alt_arrows_and_plain_keys_stay() {
    assert_eq!(mods(&other(&key("Home"))), (false, false, false, false));
    assert_eq!(
        mods(&other(&alt(key("ArrowUp")))),
        (false, true, false, false)
    );
    assert_eq!(mods(&other(&key("a"))), (false, false, false, false));
}

#[test]
fn off_the_mac_control_up_and_down_do_not_become_the_documents_ends() {
    assert_eq!(
        mods(&other(&ctrl(key("ArrowUp")))),
        (false, false, false, true)
    );
    assert_eq!(
        mods(&other(&ctrl(key("ArrowDown")))),
        (false, false, false, true)
    );
}

#[test]
fn off_the_mac_control_alt_arrows_add_cursors_or_mean_nothing() {
    let up = other(&alt(ctrl(key("ArrowUp"))));
    assert_eq!(mods(&up), (true, true, false, false));
    let mac = editor_key_input(
        &alt(meta(key("ArrowUp"))),
        Held::default(),
        Platform::Mac,
        false,
    );
    assert_eq!(key_action(&up), key_action(&mac));
    assert_eq!(key_action(&other(&alt(ctrl(key("ArrowLeft"))))), None);
}

#[test]
fn off_the_mac_every_other_control_shortcut_becomes_its_command_twin() {
    assert_eq!(mods(&other(&ctrl(key("s")))), (true, false, false, false));
    assert_eq!(
        mods(&other(&shift(ctrl(key("z"))))),
        (true, false, true, false)
    );
    assert_eq!(
        mods(&other(&alt(ctrl(key("f"))))),
        (true, true, false, false)
    );
}

#[test]
fn off_the_mac_control_shift_brackets_fold_by_the_physical_key() {
    let f = other(&code(shift(ctrl(key("{"))), "BracketLeft"));
    assert_eq!(f.key, "[");
    assert_eq!(mods(&f), (true, true, false, false));
    assert_eq!(fold_key_action(&f), Some(FoldKey::Fold));
    assert_eq!(
        fold_key_action(&other(&code(shift(ctrl(key("}"))), "BracketRight"))),
        Some(FoldKey::Unfold)
    );
    assert_eq!(
        fold_key_action(&other(&alt(ctrl(key("0"))))),
        Some(FoldKey::FoldAll)
    );
    assert_eq!(
        fold_key_action(&other(&alt(ctrl(key("j"))))),
        Some(FoldKey::UnfoldAll)
    );
}

#[test]
fn off_the_mac_a_key_reaches_the_same_command_the_mac_key_does() {
    let mac =
        |k: &KeyInput| key_action(&editor_key_input(k, Held::default(), Platform::Mac, false));
    let off = |k: &KeyInput| key_action(&other(k));
    assert_eq!(off(&ctrl(key("ArrowLeft"))), mac(&alt(key("ArrowLeft"))));
    assert_eq!(off(&ctrl(key("Backspace"))), mac(&alt(key("Backspace"))));
    assert_eq!(off(&ctrl(key("Home"))), mac(&meta(key("Home"))));
    assert_eq!(off(&ctrl(key("s"))), mac(&meta(key("s"))));
    assert!(off(&ctrl(key("ArrowLeft"))).is_some());
    assert!(off(&ctrl(key("s"))).is_some());
}

#[test]
fn off_the_mac_altgr_and_the_super_key_show_plain_typing() {
    let at = editor_key_input(
        &alt(ctrl(key("@"))),
        Held { alt_graph: true },
        Platform::Other,
        false,
    );
    assert_eq!(mods(&at), (false, false, false, false));
    let backslash = editor_key_input(
        &alt(ctrl(key("\\"))),
        Held { alt_graph: true },
        Platform::Other,
        false,
    );
    assert_eq!(key_action(&backslash), None);
    let sup = other(&meta(key("k")));
    assert_eq!(sup.key, "Unidentified");
    assert_eq!(mods(&sup), (false, false, false, false));
}

#[test]
fn vi_knows_the_control_letters_of_its_grammar() {
    for k in [
        "r", "v", "o", "i", "f", "b", "d", "u", "a", "x", "e", "y", "n", "p", "c", "[",
    ] {
        assert!(VI_CTRL_KEYS.contains(k), "{k}");
    }
    assert!(!VI_CTRL_KEYS.contains("z"));
    assert!(!VI_CTRL_KEYS.contains("s"));
}

#[test]
fn with_vi_on_a_vi_control_letter_stays_vis() {
    for k in VI_CTRL_KEYS.iter() {
        assert_eq!(
            mods(&other_vi(&ctrl(key(k)))),
            (false, false, false, true),
            "{k}"
        );
    }
}

#[test]
fn with_vi_on_the_editors_command_on_such_a_letter_is_its_control_shift_form() {
    assert_eq!(
        mods(&other_vi(&shift(ctrl(key("C"))))),
        (true, false, false, false)
    );
    assert_eq!(
        mods(&other_vi(&shift(ctrl(key("V"))))),
        (true, false, false, false)
    );
}

#[test]
fn with_vi_on_control_alt_stays_reachable_and_unknown_letters_keep_their_control_form() {
    assert_eq!(
        mods(&other_vi(&alt(ctrl(key("f"))))),
        (true, true, false, false)
    );
    assert_eq!(
        mods(&other_vi(&ctrl(key("z")))),
        (true, false, false, false)
    );
    assert_eq!(
        mods(&other_vi(&ctrl(key("s")))),
        (true, false, false, false)
    );
    assert_eq!(
        mods(&other_vi(&shift(ctrl(key("z"))))),
        (true, false, true, false)
    );
    assert_eq!(
        mods(&other_vi(&ctrl(key("ArrowLeft")))),
        (false, true, false, false)
    );
    assert_eq!(
        mods(&other_vi(&ctrl(key("Home")))),
        (true, false, false, false)
    );
}

#[test]
fn the_language_servers_keys() {
    let press = |key: &str, meta: bool, alt: bool, shift: bool, ctrl: bool| KeyInput {
        key: key.into(),
        meta,
        alt,
        shift,
        ctrl,
        ..KeyInput::default()
    };
    assert_eq!(
        lsp_key_action(&press("F12", false, false, false, false)),
        Some(LspKey::Definition)
    );
    assert_eq!(
        lsp_key_action(&press("F12", true, false, false, false)),
        Some(LspKey::Implementations)
    );
    assert_eq!(
        lsp_key_action(&press("F12", false, false, true, false)),
        Some(LspKey::References)
    );
    assert_eq!(
        lsp_key_action(&press("F8", false, false, true, false)),
        Some(LspKey::PreviousProblem)
    );
    assert_eq!(
        lsp_key_action(&press(" ", false, false, false, true)),
        Some(LspKey::Complete)
    );
    assert_eq!(
        lsp_key_action(&press(" ", true, false, false, false)),
        Some(LspKey::Complete)
    );
    assert_eq!(
        lsp_key_action(&press(" ", true, false, true, false)),
        Some(LspKey::Signature)
    );
    assert_eq!(
        lsp_key_action(&press(".", true, false, false, false)),
        Some(LspKey::CodeActions)
    );
    assert_eq!(
        lsp_key_action(&press("L", true, false, false, false)),
        Some(LspKey::CodeActionsOrLine)
    );
    let mut format = press("Ï", false, true, true, false);
    format.code = Some("KeyF".into());
    assert_eq!(lsp_key_action(&format), Some(LspKey::Format));
    assert_eq!(
        lsp_key_action(&press(" ", false, false, false, false)),
        None
    );
    assert_eq!(
        lsp_key_action(&press("F12", false, true, false, false)),
        None
    );
}
