//! Direct key bindings, parsed only at startup or explicit reload. The event path uses typed actions,
//! a small precomputed table and exact modifier matching.
use smithay::input::keyboard::{keysyms, xkb, Keysym};

use super::KeyboardAction;
use crate::{
    launch_route::LaunchPlacement,
    layout::{Axis, Direction},
};

const SUPER: u8 = 1;
const CTRL: u8 = 2;
const ALT: u8 = 4;
const SHIFT: u8 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Chord {
    key: u32,
    mods: u8,
}

impl Chord {
    const fn new(key: u32, mods: u8) -> Self {
        Self { key, mods }
    }

    fn from_event(symbol: Keysym, logo: bool, ctrl: bool, alt: bool, shift: bool) -> Self {
        Self {
            key: normalize(symbol.raw()),
            mods: u8::from(logo) * SUPER
                | u8::from(ctrl) * CTRL
                | u8::from(alt) * ALT
                | u8::from(shift) * SHIFT,
        }
    }

    fn parse(value: &str) -> Result<Self, &'static str> {
        let (modifiers, key) = value
            .rsplit_once('+')
            .ok_or("binding needs a modifier and a key")?;
        let mut mods = 0;
        for modifier in modifiers.split('+') {
            let bit = match modifier.trim() {
                "Super" => SUPER,
                "Ctrl" => CTRL,
                "Alt" => ALT,
                "Shift" => SHIFT,
                _ => return Err("unknown modifier (use Super, Ctrl, Alt or Shift)"),
            };
            if mods & bit != 0 {
                return Err("duplicate modifier");
            }
            mods |= bit;
        }
        let sym = match key.trim() {
            "Enter" => keysyms::KEY_Return.into(),
            name => xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS),
        };
        if sym.raw() == 0 || sym.is_modifier_key() {
            return Err("unknown or modifier-only key");
        }
        let chord = Self::new(normalize(sym.raw()), mods);
        if chord.reserved() {
            return Err("reserved session or input shortcut");
        }
        Ok(chord)
    }

    fn reserved(self) -> bool {
        // Session control takes priority even if a driver reports a
        // layout-specific modified symbol. Keep mode entry, command entry
        // and the transitional prefix protected from accidental overrides.
        (self.mods == SUPER
            && matches!(
                self.key,
                keysyms::KEY_Escape
                    | keysyms::KEY_bracketleft
                    | keysyms::KEY_w
                    | keysyms::KEY_colon
            ))
            || (self.mods == SUPER | SHIFT
                && matches!(
                    self.key,
                    keysyms::KEY_e
                        | keysyms::KEY_Escape
                        | keysyms::KEY_semicolon
                        | keysyms::KEY_colon
                ))
            || (self.mods == ALT && self.key == keysyms::KEY_space)
            || (self.mods & (CTRL | ALT) == (CTRL | ALT)
                && (keysyms::KEY_F1..=keysyms::KEY_F12).contains(&self.key))
            || matches!(
                self.key,
                keysyms::KEY_XF86AudioRaiseVolume
                    | keysyms::KEY_XF86AudioLowerVolume
                    | keysyms::KEY_XF86AudioMute
            )
            || (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12).contains(&self.key)
    }
}

fn normalize(key: u32) -> u32 {
    if (b'A' as u32..=b'Z' as u32).contains(&key) {
        key + 32
    } else {
        key
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Binding {
    chord: Chord,
    action: KeyboardAction,
}

pub(super) const NAMED_COMMANDS: &[&str] = &[
    "launch_terminal",
    "reload_config",
    "focus_left",
    "focus_down",
    "focus_up",
    "focus_right",
    "move_window_left",
    "move_window_down",
    "move_window_up",
    "move_window_right",
    "resize_height_grow",
    "resize_height_shrink",
    "resize_width_grow",
    "resize_width_shrink",
    "equalize",
    "toggle_fullscreen",
    "toggle_floating",
    "toggle_minimize",
    "focus_layer",
    "new_tab",
    "move_window_to_new_tab",
    "list_windows",
    "pick_window",
    "move_to_next_tab",
    "move_to_prev_tab",
    "tab_next",
    "tab_previous",
    "close_window",
    "close_tab",
    "close_workspace",
    "split_horizontal",
    "split_vertical",
    "launch_split_horizontal",
    "launch_split_vertical",
];

pub(super) fn named_action(name: &str) -> Option<KeyboardAction> {
    use Direction::*;
    use KeyboardAction::*;
    Some(match name {
        "launch_terminal" => LaunchTerminal,
        "reload_config" => ReloadConfig,
        "focus_left" => Focus(Left),
        "focus_down" => Focus(Down),
        "focus_up" => Focus(Up),
        "focus_right" => Focus(Right),
        "move_window_left" => Move(Left),
        "move_window_down" => Move(Down),
        "move_window_up" => Move(Up),
        "move_window_right" => Move(Right),
        "resize_height_grow" => ResizeSize {
            axis: Axis::Y,
            grow: true,
        },
        "resize_height_shrink" => ResizeSize {
            axis: Axis::Y,
            grow: false,
        },
        "resize_width_grow" => ResizeSize {
            axis: Axis::X,
            grow: true,
        },
        "resize_width_shrink" => ResizeSize {
            axis: Axis::X,
            grow: false,
        },
        "equalize" => Equalize,
        "toggle_fullscreen" => ToggleFullscreen,
        "toggle_floating" => ToggleFloating,
        "toggle_minimize" => ToggleMinimize,
        "focus_layer" => FocusLayer,
        "new_tab" => LaunchFuzzel(Some(LaunchPlacement::Tab)),
        "move_window_to_new_tab" => MoveWindowToNewTab,
        "list_windows" => ListWindows,
        "pick_window" => PickWindow,
        "move_to_next_tab" => MoveToAdjacentInner { backwards: false },
        "move_to_prev_tab" => MoveToAdjacentInner { backwards: true },
        "tab_next" => CycleTab { backwards: false },
        "tab_previous" => CycleTab { backwards: true },
        "close_window" => CloseFocusedWindow,
        "close_tab" => CloseTab,
        "close_workspace" => CloseWorkspace,
        "split_horizontal" => Split(Some(Axis::Y)),
        "split_vertical" => Split(Some(Axis::X)),
        "launch_split_horizontal" => LaunchFuzzel(Some(LaunchPlacement::Split(Axis::Y))),
        "launch_split_vertical" => LaunchFuzzel(Some(LaunchPlacement::Split(Axis::X))),
        _ => {
            let (number, move_window) =
                if let Some(number) = name.strip_prefix("move_to_workspace_") {
                    (number, true)
                } else {
                    (name.strip_prefix("workspace_")?, false)
                };
            let number = number.parse::<u32>().ok().filter(|number| *number > 0)?;
            if move_window {
                MoveToWorkspace(number)
            } else {
                SelectWorkspace(number)
            }
        }
    })
}

impl Binding {
    const fn new(key: u32, mods: u8, action: KeyboardAction) -> Self {
        Self {
            chord: Chord::new(key, mods),
            action,
        }
    }

    pub(crate) fn parse(name: &str, value: &str) -> Option<Result<Self, &'static str>> {
        let action = named_action(name)?;
        Some(Chord::parse(value).map(|chord| Self { chord, action }))
    }

    pub(crate) fn resolve(overrides: Vec<Self>) -> Result<Vec<Self>, &'static str> {
        // Empty config uses a static table without allocation.
        if overrides.is_empty() {
            return Ok(overrides);
        }
        let mut result = DEFAULT.to_vec();
        for (i, binding) in overrides.iter().enumerate() {
            if overrides[..i]
                .iter()
                .any(|other| other.action == binding.action)
            {
                return Err("duplicate action binding");
            }
            if let Some(existing) = result.iter_mut().find(|old| old.action == binding.action) {
                *existing = *binding;
            } else {
                result.push(*binding);
            }
        }
        for (i, binding) in result.iter().enumerate() {
            if result[..i].iter().any(|other| other.chord == binding.chord) {
                return Err("conflicting key bindings");
            }
        }
        Ok(result)
    }
}

const DEFAULT: &[Binding] = &[
    Binding::new(keysyms::KEY_Return, SUPER, KeyboardAction::LaunchTerminal),
    Binding::new(keysyms::KEY_c, SUPER | SHIFT, KeyboardAction::ReloadConfig),
    Binding::new(
        keysyms::KEY_h,
        SUPER,
        KeyboardAction::Focus(Direction::Left),
    ),
    Binding::new(
        keysyms::KEY_j,
        SUPER,
        KeyboardAction::Focus(Direction::Down),
    ),
    Binding::new(keysyms::KEY_k, SUPER, KeyboardAction::Focus(Direction::Up)),
    Binding::new(
        keysyms::KEY_l,
        SUPER,
        KeyboardAction::Focus(Direction::Right),
    ),
    Binding::new(
        keysyms::KEY_h,
        SUPER | SHIFT,
        KeyboardAction::Move(Direction::Left),
    ),
    Binding::new(
        keysyms::KEY_j,
        SUPER | SHIFT,
        KeyboardAction::Move(Direction::Down),
    ),
    Binding::new(
        keysyms::KEY_k,
        SUPER | SHIFT,
        KeyboardAction::Move(Direction::Up),
    ),
    Binding::new(
        keysyms::KEY_l,
        SUPER | SHIFT,
        KeyboardAction::Move(Direction::Right),
    ),
    Binding::new(keysyms::KEY_f, SUPER, KeyboardAction::ToggleFullscreen),
    Binding::new(keysyms::KEY_m, SUPER, KeyboardAction::ToggleMinimize),
    Binding::new(keysyms::KEY_p, SUPER, KeyboardAction::PickWindow),
    Binding::new(keysyms::KEY_q, SUPER, KeyboardAction::CloseFocusedWindow),
    Binding::new(keysyms::KEY_q, CTRL | SHIFT, KeyboardAction::CloseWorkspace),
    Binding::new(
        keysyms::KEY_x,
        SUPER,
        KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Split(Axis::Y))),
    ),
    Binding::new(
        keysyms::KEY_v,
        SUPER,
        KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Split(Axis::X))),
    ),
    Binding::new(
        keysyms::KEY_space,
        SUPER | SHIFT,
        KeyboardAction::ToggleFloating,
    ),
    Binding::new(keysyms::KEY_space, SUPER, KeyboardAction::FocusLayer),
    Binding::new(
        keysyms::KEY_t,
        SUPER,
        KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Tab)),
    ),
    Binding::new(
        keysyms::KEY_t,
        SUPER | SHIFT,
        KeyboardAction::MoveWindowToNewTab,
    ),
    Binding::new(
        keysyms::KEY_g,
        SUPER,
        KeyboardAction::CycleTab { backwards: false },
    ),
    Binding::new(
        keysyms::KEY_g,
        SUPER | SHIFT,
        KeyboardAction::CycleTab { backwards: true },
    ),
    Binding::new(keysyms::KEY_equal, SUPER, KeyboardAction::Equalize),
    Binding::new(keysyms::KEY_1, SUPER, KeyboardAction::SelectWorkspace(1)),
    Binding::new(keysyms::KEY_2, SUPER, KeyboardAction::SelectWorkspace(2)),
    Binding::new(keysyms::KEY_3, SUPER, KeyboardAction::SelectWorkspace(3)),
    Binding::new(keysyms::KEY_4, SUPER, KeyboardAction::SelectWorkspace(4)),
    Binding::new(keysyms::KEY_5, SUPER, KeyboardAction::SelectWorkspace(5)),
    Binding::new(keysyms::KEY_6, SUPER, KeyboardAction::SelectWorkspace(6)),
    Binding::new(keysyms::KEY_7, SUPER, KeyboardAction::SelectWorkspace(7)),
    Binding::new(keysyms::KEY_8, SUPER, KeyboardAction::SelectWorkspace(8)),
    Binding::new(keysyms::KEY_9, SUPER, KeyboardAction::SelectWorkspace(9)),
    Binding::new(keysyms::KEY_0, SUPER, KeyboardAction::SelectWorkspace(10)),
    Binding::new(
        keysyms::KEY_1,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(1),
    ),
    Binding::new(
        keysyms::KEY_2,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(2),
    ),
    Binding::new(
        keysyms::KEY_3,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(3),
    ),
    Binding::new(
        keysyms::KEY_4,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(4),
    ),
    Binding::new(
        keysyms::KEY_5,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(5),
    ),
    Binding::new(
        keysyms::KEY_6,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(6),
    ),
    Binding::new(
        keysyms::KEY_7,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(7),
    ),
    Binding::new(
        keysyms::KEY_8,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(8),
    ),
    Binding::new(
        keysyms::KEY_9,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(9),
    ),
    Binding::new(
        keysyms::KEY_0,
        SUPER | SHIFT,
        KeyboardAction::MoveToWorkspace(10),
    ),
];

pub(super) fn lookup(
    bindings: &[Binding],
    symbol: Keysym,
    logo: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<KeyboardAction> {
    if !(logo || ctrl || alt || shift) || symbol.is_modifier_key() {
        return None;
    }
    let chord = Chord::from_event(symbol, logo, ctrl, alt, shift);
    let bindings = if bindings.is_empty() {
        DEFAULT
    } else {
        bindings
    };
    bindings
        .iter()
        .find(|binding| binding.chord == chord)
        .map(|binding| binding.action)
}

#[cfg(test)]
mod tests {
    #[test]
    fn documented_bindings_match_static_defaults_and_optional_actions_parse() {
        let template = include_str!("../../example/default.config");
        let (defaults, optional) = template.split_once("# ---- Optional actions").unwrap();
        let parse = |text: &str| {
            text.lines()
                .filter_map(|line| line.strip_prefix("# "))
                .filter_map(|line| line.split_once(" = "))
                .filter_map(|(name, value)| super::Binding::parse(name, value))
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let documented = parse(defaults);
        assert_eq!(documented, super::DEFAULT);
        let optional = parse(optional);
        assert_eq!(optional.len(), 12);
        assert!(super::Binding::resolve(optional).is_ok());
    }

    use super::*;
    fn binding(name: &str, value: &str) -> Binding {
        Binding::parse(name, value).unwrap().unwrap()
    }

    #[test]
    fn workspace_close_has_configurable_ctrl_shift_q_default() {
        let q = keysyms::KEY_q.into();
        assert_eq!(
            lookup(&[], q, false, true, false, true),
            Some(KeyboardAction::CloseWorkspace)
        );
        assert_eq!(lookup(&[], q, false, true, false, false), None);
        assert_eq!(lookup(&[], q, true, true, false, true), None);
        let configured = Binding::resolve(vec![binding("close_workspace", "Alt+q")]).unwrap();
        assert_eq!(lookup(&configured, q, false, true, false, true), None);
        assert_eq!(
            lookup(&configured, q, false, false, true, false),
            Some(KeyboardAction::CloseWorkspace)
        );
        assert!(Binding::resolve(vec![binding("close_tab", "Ctrl+Shift+q")]).is_err());
    }

    #[test]
    fn terminal_shortcut_is_configurable_and_conflicts_are_checked() {
        let enter = keysyms::KEY_Return.into();
        assert_eq!(
            lookup(&[], enter, true, false, false, false),
            Some(KeyboardAction::LaunchTerminal)
        );
        assert_eq!(binding("launch_terminal", "Super+Enter"), DEFAULT[0]);
        let overrides = Binding::resolve(vec![binding("launch_terminal", "Alt+Return")]).unwrap();
        assert_eq!(lookup(&overrides, enter, true, false, false, false), None);
        assert_eq!(
            lookup(&overrides, enter, false, false, true, false),
            Some(KeyboardAction::LaunchTerminal)
        );
        assert!(Binding::resolve(vec![binding("focus_left", "Super+Enter")]).is_err());
    }

    #[test]
    fn close_and_split_launches_have_exact_configurable_direct_chords() {
        for (key, name, action) in [
            (
                keysyms::KEY_q,
                "close_window",
                KeyboardAction::CloseFocusedWindow,
            ),
            (
                keysyms::KEY_x,
                "launch_split_horizontal",
                KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Split(Axis::Y))),
            ),
            (
                keysyms::KEY_v,
                "launch_split_vertical",
                KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Split(Axis::X))),
            ),
        ] {
            assert_eq!(
                lookup(&[], key.into(), true, false, false, false),
                Some(action)
            );
            assert_eq!(lookup(&[], key.into(), false, false, false, false), None);
            assert_eq!(lookup(&[], key.into(), true, true, false, false), None);
            assert_eq!(lookup(&[], key.into(), true, false, false, true), None);
            assert_eq!(named_action(name), Some(action));
            let chord = match key {
                keysyms::KEY_q => "Alt+q",
                keysyms::KEY_x => "Alt+x",
                _ => "Alt+v",
            };
            let configured = Binding::resolve(vec![binding(name, chord)]).unwrap();
            assert_eq!(
                lookup(&configured, key.into(), true, false, false, false),
                None
            );
            assert_eq!(
                lookup(&configured, key.into(), false, false, true, false),
                Some(action)
            );
        }
        // The pre-existing Normal s/v and configurable next-split actions
        // select a direction only; they never spawn the app launcher.
        assert_eq!(
            named_action("split_horizontal"),
            Some(KeyboardAction::Split(Some(Axis::Y)))
        );
        assert_eq!(
            named_action("split_vertical"),
            Some(KeyboardAction::Split(Some(Axis::X)))
        );
    }

    #[test]
    fn picker_has_a_configurable_direct_chord() {
        assert_eq!(
            lookup(&[], keysyms::KEY_p.into(), true, false, false, false),
            Some(KeyboardAction::PickWindow)
        );
        let config = Binding::resolve(vec![binding("pick_window", "Alt+p")]).unwrap();
        assert_eq!(
            lookup(&config, keysyms::KEY_p.into(), true, false, false, false),
            None
        );
        assert_eq!(
            lookup(&config, keysyms::KEY_p.into(), false, false, true, false),
            Some(KeyboardAction::PickWindow)
        );
    }

    #[test]
    fn minimize_has_a_configurable_direct_chord() {
        assert_eq!(
            lookup(&[], keysyms::KEY_m.into(), true, false, false, false),
            Some(KeyboardAction::ToggleMinimize)
        );
        let config = Binding::resolve(vec![binding("toggle_minimize", "Alt+m")]).unwrap();
        assert_eq!(
            lookup(&config, keysyms::KEY_m.into(), true, false, false, false),
            None
        );
        assert_eq!(
            lookup(&config, keysyms::KEY_m.into(), false, false, true, false),
            Some(KeyboardAction::ToggleMinimize)
        );
    }

    #[test]
    fn tabbed_actions_are_distinct_from_workspace_actions() {
        assert_eq!(
            lookup(&[], keysyms::KEY_t.into(), true, false, false, false),
            Some(KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Tab)))
        );
        assert_eq!(
            lookup(&[], keysyms::KEY_g.into(), true, false, false, false),
            Some(KeyboardAction::CycleTab { backwards: false })
        );
        assert_eq!(
            lookup(&[], keysyms::KEY_G.into(), true, false, false, true),
            Some(KeyboardAction::CycleTab { backwards: true })
        );
        assert_eq!(
            lookup(&[], keysyms::KEY_t.into(), true, false, false, true),
            Some(KeyboardAction::MoveWindowToNewTab)
        );
        assert_eq!(
            named_action("move_window_to_new_tab"),
            Some(KeyboardAction::MoveWindowToNewTab)
        );
        let remapped = Binding::resolve(vec![
            binding("tab_next", "Alt+g"),
            binding("tab_previous", "Alt+Shift+g"),
            binding("move_window_to_new_tab", "Alt+Shift+t"),
        ])
        .unwrap();
        assert_eq!(
            lookup(&remapped, keysyms::KEY_g.into(), true, false, false, false),
            None
        );
        assert_eq!(
            lookup(&remapped, keysyms::KEY_g.into(), false, false, true, false),
            Some(KeyboardAction::CycleTab { backwards: false })
        );
        assert_eq!(
            lookup(&remapped, keysyms::KEY_t.into(), false, false, true, true),
            Some(KeyboardAction::MoveWindowToNewTab)
        );
        assert_eq!(
            named_action("tab_next"),
            Some(KeyboardAction::CycleTab { backwards: false })
        );
        assert_eq!(
            named_action("tab_previous"),
            Some(KeyboardAction::CycleTab { backwards: true })
        );
        assert_eq!(
            named_action("new_tab"),
            Some(KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Tab)))
        );
    }

    #[test]
    fn numbered_workspace_bindings_are_global_configurable_actions() {
        for number in 1..=10 {
            let key = keysyms::KEY_0 + number % 10;
            assert_eq!(
                lookup(&[], key.into(), true, false, false, false),
                Some(KeyboardAction::SelectWorkspace(number))
            );
            assert_eq!(
                lookup(&[], key.into(), true, false, false, true),
                Some(KeyboardAction::MoveToWorkspace(number))
            );
        }
        let configured = Binding::resolve(vec![
            binding("workspace_7", "Alt+7"),
            binding("workspace_42", "Super+Ctrl+2"),
        ])
        .unwrap();
        assert_eq!(
            lookup(
                &configured,
                keysyms::KEY_7.into(),
                true,
                false,
                false,
                false
            ),
            None
        );
        assert_eq!(
            lookup(
                &configured,
                keysyms::KEY_7.into(),
                false,
                false,
                true,
                false
            ),
            Some(KeyboardAction::SelectWorkspace(7))
        );
        assert_eq!(
            lookup(&configured, keysyms::KEY_2.into(), true, true, false, false),
            Some(KeyboardAction::SelectWorkspace(42))
        );
        assert!(Binding::parse("workspace_0", "Super+1").is_none());
    }

    #[test]
    fn direct_defaults_and_overrides_match_exact_modifiers() {
        assert_eq!(
            lookup(&[], keysyms::KEY_h.into(), true, false, false, false),
            Some(KeyboardAction::Focus(Direction::Left))
        );
        assert_eq!(
            lookup(&[], keysyms::KEY_h.into(), true, false, false, true),
            Some(KeyboardAction::Move(Direction::Left))
        );
        assert_eq!(
            lookup(&[], keysyms::KEY_h.into(), true, true, false, false),
            None
        );
        let bindings = Binding::resolve(vec![
            binding("move_window_left", "Super+Ctrl+h"),
            binding("focus_left", "Alt+Ctrl+a"),
        ])
        .unwrap();
        assert_eq!(
            lookup(&bindings, keysyms::KEY_h.into(), true, true, false, false),
            Some(KeyboardAction::Move(Direction::Left))
        );
        assert_eq!(
            lookup(&bindings, keysyms::KEY_h.into(), true, false, false, false),
            None
        );
        assert_eq!(
            lookup(&bindings, keysyms::KEY_h.into(), true, false, false, true),
            None
        );
        assert_eq!(
            lookup(&bindings, keysyms::KEY_A.into(), false, true, true, false),
            Some(KeyboardAction::Focus(Direction::Left))
        );
        assert_eq!(
            lookup(&bindings, keysyms::KEY_A.into(), false, true, true, true),
            None
        );
    }

    #[test]
    fn invalid_reserved_and_conflicting_bindings_are_rejected() {
        for value in [
            "h",
            "Super+Super+h",
            "Meta+h",
            "Super+not_a_keysym",
            "Super+Escape",
            "Super+Shift+e",
            "Ctrl+Alt+F2",
            "Alt+space",
            "Super+Shift+semicolon",
        ] {
            assert!(
                Binding::parse("focus_left", value).unwrap().is_err(),
                "{value}"
            );
        }
        assert!(Binding::resolve(vec![binding("focus_left", "Super+l")]).is_err());
        assert!(Binding::resolve(vec![
            binding("focus_left", "Super+l"),
            binding("focus_right", "Super+h")
        ])
        .is_ok());
        assert!(Binding::resolve(vec![
            binding("focus_left", "Alt+q"),
            binding("focus_left", "Alt+w")
        ])
        .is_err());
        assert!(Binding::parse("undefined_action", "Super+h").is_none());
    }
}
