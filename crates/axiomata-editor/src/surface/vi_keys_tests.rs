//! The cases of Axiomata-OS `fileapp/viKeys.test.ts`, one for one.
#![allow(
    clippy::fn_params_excessive_bools,
    clippy::unnecessary_wraps,
    reason = "a key press is four modifiers; the helpers build what `vi_key_for` returns, an Option"
)]

use super::*;
use crate::vi::VisualMode;

fn press(key: &str, meta: bool, alt: bool, shift: bool, ctrl: bool) -> KeyInput {
    KeyInput {
        key: key.into(),
        meta,
        alt,
        shift,
        ctrl,
        ..KeyInput::default()
    }
}

fn plain(key: &str) -> KeyInput {
    press(key, false, false, false, false)
}

fn cmd(key: &str) -> KeyInput {
    press(key, true, false, false, false)
}

const NORMAL: ViMode = ViMode::Normal;
const INSERT: ViMode = ViMode::Insert;
const VISUAL: ViMode = ViMode::Visual(VisualMode::Char);
const VISUAL_LINE: ViMode = ViMode::Visual(VisualMode::Line);

fn special(s: Special) -> Option<ViKeyDecision> {
    Some(ViKeyDecision::Key(ViKey::Special(s)))
}

fn mac_command(input: &KeyInput) -> Option<ViKeyDecision> {
    match key_action(input) {
        Some(KeyAction::Command(c)) => Some(ViKeyDecision::Key(ViKey::Command(c))),
        other => panic!("not a Mac command: {other:?}"),
    }
}

#[test]
fn leaves_characters_to_the_text_input_whatever_produced_them() {
    assert_eq!(
        vi_key_for(&plain("d"), NORMAL, false),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&plain("["), NORMAL, false),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&press("@", false, true, false, false), NORMAL, false),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&plain("Dead"), NORMAL, false),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&plain("ä"), INSERT, false),
        Some(ViKeyDecision::Text)
    );
}

#[test]
fn turns_special_keys_and_ctrl_into_vi_keys() {
    assert_eq!(
        vi_key_for(&plain("Escape"), INSERT, false),
        special(Special::Esc)
    );
    assert_eq!(
        vi_key_for(&plain("Enter"), NORMAL, false),
        special(Special::Cr)
    );
    assert_eq!(
        vi_key_for(&press("r", false, false, false, true), NORMAL, false),
        Some(ViKeyDecision::Key(ViKey::ctrl('r')))
    );
    assert_eq!(
        vi_key_for(&press("[", false, false, false, true), INSERT, false),
        Some(ViKeyDecision::Key(ViKey::ctrl('[')))
    );
    assert_eq!(
        vi_key_for(&plain("Backspace"), INSERT, false),
        special(Special::Bs)
    );
}

#[test]
fn keeps_commands_mac_meaning_outside_insert_mode() {
    assert_eq!(
        vi_key_for(&cmd("s"), NORMAL, false),
        Some(ViKeyDecision::Effect(Effect::Save))
    );
    assert_eq!(
        vi_key_for(&cmd("z"), NORMAL, false),
        Some(ViKeyDecision::Keys("u"))
    );
    assert_eq!(
        vi_key_for(&press("z", true, false, true, false), NORMAL, false),
        Some(ViKeyDecision::Keys("<C-r>"))
    );
    assert_eq!(
        vi_key_for(&cmd("c"), VISUAL, false),
        Some(ViKeyDecision::Keys("\"+y"))
    );
    assert_eq!(
        vi_key_for(&cmd("c"), NORMAL, false),
        Some(ViKeyDecision::Keys("\"+yy"))
    );
    assert_eq!(
        vi_key_for(&cmd("v"), NORMAL, false),
        Some(ViKeyDecision::Keys("\"+P"))
    );
    assert_eq!(
        vi_key_for(&cmd("/"), VISUAL_LINE, false),
        Some(ViKeyDecision::Keys("gc"))
    );
}

#[test]
fn uses_the_whole_mac_map_in_insert_and_replace_mode() {
    let word_back = press("Backspace", false, true, false, false);
    let line_start = cmd("ArrowLeft");
    for mode in [INSERT, ViMode::Replace] {
        assert_eq!(vi_key_for(&word_back, mode, false), mac_command(&word_back));
        assert_eq!(
            vi_key_for(&line_start, mode, false),
            mac_command(&line_start)
        );
        assert_eq!(
            vi_key_for(&cmd("v"), mode, false),
            Some(ViKeyDecision::Effect(Effect::Paste))
        );
    }
    assert_eq!(
        vi_key_for(&plain("x"), ViMode::Replace, false),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&plain("Escape"), ViMode::Replace, false),
        special(Special::Esc)
    );
    assert_eq!(
        vi_key_for(&plain("Backspace"), ViMode::Replace, false),
        special(Special::Bs)
    );
}

#[test]
fn turns_tab_and_shift_tab_into_vi_keys_in_insert_mode() {
    assert_eq!(
        vi_key_for(&plain("Tab"), INSERT, false),
        special(Special::Tab)
    );
    assert_eq!(
        vi_key_for(&press("Tab", false, false, true, false), INSERT, false),
        special(Special::ShiftTab)
    );
    assert_eq!(vi_key_for(&cmd("Tab"), INSERT, false), None);
}

#[test]
fn turns_page_up_and_down_into_vi_keys_in_every_mode() {
    assert_eq!(
        vi_key_for(&plain("PageUp"), NORMAL, false),
        special(Special::PageUp)
    );
    assert_eq!(
        vi_key_for(&plain("PageDown"), NORMAL, false),
        special(Special::PageDown)
    );
    assert_eq!(
        vi_key_for(&plain("PageUp"), INSERT, false),
        special(Special::PageUp)
    );
    assert_eq!(
        vi_key_for(&plain("PageDown"), VISUAL, false),
        special(Special::PageDown)
    );
}

#[test]
fn keeps_preview_and_wrap_as_effects_in_every_mode() {
    let modes = [
        NORMAL,
        INSERT,
        ViMode::Replace,
        VISUAL,
        VISUAL_LINE,
        ViMode::Visual(VisualMode::Block),
    ];
    for mode in modes {
        assert_eq!(
            vi_key_for(&press("v", true, false, true, false), mode, false),
            Some(ViKeyDecision::Effect(Effect::TogglePreview))
        );
        let mut wrap = press("Ω", false, true, false, false);
        wrap.key_code = Some(90);
        assert_eq!(
            vi_key_for(&wrap, mode, false),
            Some(ViKeyDecision::Effect(Effect::ToggleWrap))
        );
    }
}

#[test]
fn refuses_ctrl_with_a_key_that_is_not_a_letter_or_bracket() {
    for key in ["1", "]", "Escape"] {
        assert_eq!(
            vi_key_for(&press(key, false, false, false, true), NORMAL, false),
            None
        );
    }
}

#[test]
fn edits_the_command_line_with_its_own_vi_keys() {
    assert_eq!(
        vi_key_for(&plain("Escape"), NORMAL, true),
        special(Special::Esc)
    );
    assert_eq!(
        vi_key_for(&plain("Enter"), NORMAL, true),
        special(Special::Cr)
    );
    assert_eq!(
        vi_key_for(&plain("ArrowLeft"), NORMAL, true),
        special(Special::Left)
    );
    assert_eq!(
        vi_key_for(&plain("ArrowRight"), NORMAL, true),
        special(Special::Right)
    );
    assert_eq!(
        vi_key_for(&plain("ArrowUp"), NORMAL, true),
        special(Special::Up)
    );
    assert_eq!(
        vi_key_for(&plain("ArrowDown"), NORMAL, true),
        special(Special::Down)
    );
    assert_eq!(
        vi_key_for(&plain("Tab"), NORMAL, true),
        special(Special::Tab)
    );
    assert_eq!(
        vi_key_for(&press("Tab", false, false, true, false), NORMAL, true),
        special(Special::ShiftTab)
    );
    let word_back = press("Backspace", false, true, false, false);
    assert_eq!(
        vi_key_for(&word_back, NORMAL, true),
        mac_command(&word_back)
    );
    assert_eq!(
        vi_key_for(&cmd("v"), NORMAL, true),
        Some(ViKeyDecision::Effect(Effect::Paste))
    );
    assert_eq!(vi_key_for(&cmd("c"), NORMAL, true), None);
    assert_eq!(
        vi_key_for(&plain("x"), NORMAL, true),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&plain("ä"), NORMAL, true),
        Some(ViKeyDecision::Text)
    );
    assert_eq!(
        vi_key_for(&press("r", false, false, false, true), NORMAL, true),
        Some(ViKeyDecision::Key(ViKey::ctrl('r')))
    );
}

#[test]
fn command_a_selects_the_whole_file_from_visual_mode_too() {
    assert_eq!(
        vi_key_for(&cmd("a"), VISUAL, false),
        Some(ViKeyDecision::Keys("<Esc>ggVG"))
    );
    assert_eq!(
        vi_key_for(&cmd("a"), VISUAL_LINE, false),
        Some(ViKeyDecision::Keys("<Esc>ggVG"))
    );
    assert_eq!(
        vi_key_for(&cmd("a"), NORMAL, false),
        Some(ViKeyDecision::Keys("ggVG"))
    );
}
