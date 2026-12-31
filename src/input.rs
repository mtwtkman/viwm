pub(crate) mod bindings;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::{
        keyboard::{keysyms, FilterResult, KeyboardTarget, Keycode, Keysym},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    utils::{Clock, Monotonic, Serial, SERIAL_COUNTER},
};

use crate::{
    launch_route::LaunchPlacement,
    layout::{Axis as SplitAxis, Direction},
    state::ViWm,
    volume::Control,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NativeKeyAction {
    Quit,
    SwitchVt(i32),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum InputMode {
    #[default]
    Insert,
    Normal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KeyboardAction {
    Swallow,
    Native(NativeKeyAction),
    Audio(Control),
    Mode(InputMode),
    Focus(Direction),
    Move(Direction),
    ResizeSize {
        axis: SplitAxis,
        grow: bool,
    },
    Equalize,
    Split(Option<SplitAxis>),
    NewTab,
    SelectWorkspace(u32),
    MoveToWorkspace(u32),
    CycleTab {
        backwards: bool,
    },
    CycleWorkspace {
        backwards: bool,
    },
    MoveToTab {
        backwards: bool,
    },
    MoveWindowToNewTab,
    SplitToTab {
        axis: SplitAxis,
        number: usize,
    },
    ListWindows,
    PickWindow,
    PickKey(char),
    CompleteCommand,
    MoveToAdjacentInner {
        backwards: bool,
    },
    CloseEmptyTab,
    CloseFocusedWindow,
    CloseTab,
    CloseWorkspace,
    UnknownCommand,
    LaunchFuzzel(Option<LaunchPlacement>),
    LaunchTerminal,
    ReloadConfig,
    ToggleFullscreen,
    ToggleFloating,
    ToggleMinimize,
    FocusLayer,
    #[cfg(feature = "test-privacy-shield")]
    TestPrivacyShield,
}

#[derive(Default)]
pub(crate) enum ModalSequence {
    #[default]
    Idle,
    G,
    Command(String),
}

impl ModalSequence {
    pub(crate) fn command(&self) -> Option<&str> {
        match self {
            Self::Command(text) => Some(text),
            _ => None,
        }
    }

    fn handle(
        &mut self,
        raw: Keysym,
        modified: Keysym,
        plain: bool,
        shift: bool,
    ) -> Option<KeyboardAction> {
        let action = match self {
            Self::Idle => {
                if !plain {
                    return None;
                }
                if modified.raw() == keysyms::KEY_colon {
                    *self = Self::Command(String::new());
                } else if raw.raw() == keysyms::KEY_g && !shift {
                    *self = Self::G;
                } else {
                    return None;
                }
                KeyboardAction::Swallow
            }
            _ if modified.raw() == keysyms::KEY_Escape => {
                *self = Self::Idle;
                KeyboardAction::Swallow
            }
            _ if modified.is_modifier_key() => KeyboardAction::Swallow,
            Self::G => {
                *self = Self::Idle;
                if plain && raw.raw() == keysyms::KEY_t {
                    KeyboardAction::CycleTab { backwards: shift }
                } else {
                    KeyboardAction::Swallow
                }
            }
            Self::Command(text) => {
                if !plain {
                    *self = Self::Idle;
                } else {
                    match modified.raw() {
                        keysyms::KEY_Return | keysyms::KEY_KP_Enter => {
                            let action = match text.as_str() {
                                "q" => KeyboardAction::CloseFocusedWindow,
                                "tabc" => KeyboardAction::CloseTab,
                                "qa" => KeyboardAction::CloseWorkspace,
                                "reload" => KeyboardAction::ReloadConfig,
                                "exit" => KeyboardAction::Native(NativeKeyAction::Quit),
                                "float" => KeyboardAction::ToggleFloating,
                                "new" => KeyboardAction::LaunchFuzzel(None),
                                "sp" => KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Split(
                                    SplitAxis::Y,
                                ))),
                                "vsp" => KeyboardAction::LaunchFuzzel(Some(
                                    LaunchPlacement::Split(SplitAxis::X),
                                )),
                                "tab" => KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Tab)),
                                "tabdetach" => KeyboardAction::MoveWindowToNewTab,
                                "ls" => KeyboardAction::ListWindows,
                                "pick" => KeyboardAction::PickWindow,
                                "ws" => {
                                    KeyboardAction::LaunchFuzzel(Some(LaunchPlacement::Workspace))
                                }
                                "" => KeyboardAction::Swallow,
                                _ => text
                                    .strip_prefix("ws ")
                                    .and_then(|number| number.trim().parse::<u32>().ok())
                                    .filter(|number| *number > 0)
                                    .map(KeyboardAction::SelectWorkspace)
                                    .or_else(|| {
                                        text.strip_prefix("move ")
                                            .and_then(|number| number.trim().parse::<u32>().ok())
                                            .filter(|number| *number > 0)
                                            .map(KeyboardAction::MoveToWorkspace)
                                    })
                                    .or_else(|| parse_tab_split(text))
                                    .or_else(|| bindings::named_action(text))
                                    .unwrap_or(KeyboardAction::UnknownCommand),
                            };
                            *self = Self::Idle;
                            return Some(action);
                        }
                        keysyms::KEY_Tab | keysyms::KEY_KP_Tab => {
                            return Some(KeyboardAction::CompleteCommand);
                        }
                        keysyms::KEY_BackSpace => {
                            if text.pop().is_none() {
                                *self = Self::Idle;
                            }
                        }
                        _ => {
                            // Do not drop an unknown key from a command and
                            // accidentally turn a different sequence into q.
                            let ch = modified
                                .key_char()
                                .filter(|ch| ch.is_ascii_graphic() || *ch == ' ')
                                .unwrap_or('?');
                            if text.len() < 48 {
                                text.push(ch);
                            } else {
                                *self = Self::Idle;
                            }
                        }
                    }
                }
                KeyboardAction::Swallow
            }
        };
        Some(action)
    }
}

fn parse_tab_split(text: &str) -> Option<KeyboardAction> {
    let mut words = text.split_ascii_whitespace();
    let axis = match words.next()? {
        "sp" => SplitAxis::Y,
        "vsp" => SplitAxis::X,
        _ => return None,
    };
    if words.next()? != "t" {
        return None;
    }
    let number = words.next()?.parse().ok()?;
    words
        .next()
        .is_none()
        .then_some(KeyboardAction::SplitToTab { axis, number })
}

/// A completion snapshot is allocated only on Tab, and its result is never
/// interpreted as an action until the user explicitly presses Return.
pub(crate) struct CommandCompletion {
    pub(crate) rows: Vec<String>,
    original: String,
    tabs: Vec<u64>,
    active: u64,
    output: Option<smithay::output::Output>,
    prefix: String,
    suffix: &'static str,
}

fn completion_rows(
    original: &str,
    current: usize,
    count: usize,
    workspaces: &[u32],
) -> (Vec<String>, String, &'static str) {
    let (prefix, suffix, mut rows): (String, &'static str, Vec<String>) =
        if let Some((command, rest)) = original.split_once(' ') {
            match command {
                "sp" | "vsp" => {
                    let rest = rest.trim_start();
                    if let Some(("t", partial)) = rest.split_once(' ') {
                        let partial = partial.trim_start();
                        (
                            format!("{command} t "),
                            "",
                            (1..=count)
                                .filter(|number| *number != current)
                                .map(|number| number.to_string())
                                .filter(|number| number.starts_with(partial))
                                .collect(),
                        )
                    } else {
                        (
                            format!("{command} "),
                            " ",
                            if "t".starts_with(rest) && count > 1 {
                                vec!["t".into()]
                            } else {
                                Vec::new()
                            },
                        )
                    }
                }
                "ws" | "move" => (
                    format!("{command} "),
                    "",
                    workspaces
                        .iter()
                        .map(|number| number.to_string())
                        .filter(|number| number.starts_with(rest.trim_start()))
                        .collect(),
                ),
                _ => (String::new(), "", Vec::new()),
            }
        } else {
            let names = [
                "exit",
                "float",
                "ls",
                "move",
                "new",
                "pick",
                "q",
                "qa",
                "reload",
                "sp",
                "tab",
                "tabc",
                "tabdetach",
                "vsp",
                "ws",
            ];
            (
                String::new(),
                "",
                names
                    .into_iter()
                    .chain(bindings::NAMED_COMMANDS.iter().copied())
                    .filter(|name| name.starts_with(original))
                    .map(str::to_owned)
                    .chain(
                        workspaces
                            .iter()
                            .flat_map(|number| {
                                [
                                    format!("workspace_{number}"),
                                    format!("move_to_workspace_{number}"),
                                ]
                            })
                            .filter(|name| name.starts_with(original)),
                    )
                    .collect(),
            )
        };
    rows.sort_unstable();
    rows.dedup();
    (rows, prefix, suffix)
}

impl ViWm {
    pub(crate) fn command_completion(&self) -> Option<CommandCompletion> {
        let original = self.modal_sequence.command()?;
        let owner = &self.workspaces.active;
        let range = owner.workspace_range(owner.active_tab);
        let mut workspaces: Vec<_> = self
            .workspaces
            .iter()
            .flat_map(|owner| owner.tabs.iter().map(|page| page.number))
            .collect();
        workspaces.sort_unstable();
        workspaces.dedup();
        let (rows, prefix, suffix) = completion_rows(
            original,
            owner.active_tab - range.start + 1,
            range.len(),
            &workspaces,
        );
        if rows.is_empty() {
            return None;
        }
        Some(CommandCompletion {
            rows,
            original: original.to_owned(),
            tabs: owner.tabs[range].iter().map(|page| page.id).collect(),
            active: owner.tab().id,
            output: owner.output().cloned(),
            prefix,
            suffix,
        })
    }

    pub(crate) fn apply_command_completion(&mut self, snapshot: CommandCompletion, row: &str) {
        let Some(current) = self.command_completion() else {
            return;
        };
        if snapshot.original != current.original
            || snapshot.active != current.active
            || snapshot.output != current.output
            || snapshot.tabs != current.tabs
            || !current.rows.iter().any(|candidate| candidate == row)
        {
            return;
        }
        let suffix = if snapshot.prefix.is_empty() && row == "move" {
            " "
        } else {
            snapshot.suffix
        };
        let text = format!("{}{row}{suffix}", snapshot.prefix);
        if text.len() <= 48 {
            self.modal_sequence = ModalSequence::Command(text);
        }
    }
}

fn window_direction(symbol: Keysym) -> Option<Direction> {
    match symbol.raw() {
        keysyms::KEY_h => Some(Direction::Left),
        keysyms::KEY_j => Some(Direction::Down),
        keysyms::KEY_k => Some(Direction::Up),
        keysyms::KEY_l => Some(Direction::Right),
        _ => None,
    }
}

// Expire lazily on the next key, so starting a chord needs no timer or redraw.
const FOCUS_PREFIX_MS: u32 = 1500;

fn focus_prefix_action(
    started: &mut Option<u32>,
    raw: Keysym,
    modified: Keysym,
    logo: bool,
    no_ctrl_alt: bool,
    shift: bool,
    time: u32,
) -> Option<KeyboardAction> {
    if logo && no_ctrl_alt && !shift && raw.raw() == keysyms::KEY_w {
        *started = Some(time);
        return Some(KeyboardAction::Swallow);
    }
    if modified.is_modifier_key() {
        return None;
    }
    let start = started.take()?;
    if time.wrapping_sub(start) >= FOCUS_PREFIX_MS || !no_ctrl_alt {
        return None;
    }
    if !logo && modified.raw() == keysyms::KEY_Escape {
        return Some(KeyboardAction::Swallow);
    }
    match modified.raw() {
        keysyms::KEY_equal => Some(KeyboardAction::Equalize),
        _ => window_direction(raw).map(|direction| {
            if shift {
                KeyboardAction::Move(direction)
            } else {
                KeyboardAction::Focus(direction)
            }
        }),
    }
}

fn launcher_shortcut(symbol: Keysym, logo: bool, ctrl: bool, alt: bool, shift: bool) -> bool {
    alt && !logo && !ctrl && !shift && symbol.raw() == keysyms::KEY_space
}

fn direct_command_shortcut(modified: Keysym, logo: bool, ctrl: bool, alt: bool) -> bool {
    logo && !ctrl && !alt && modified.raw() == keysyms::KEY_colon
}

fn normal_resize_action(
    mode: InputMode,
    modified: Keysym,
    logo: bool,
    ctrl: bool,
    alt: bool,
) -> Option<KeyboardAction> {
    if mode != InputMode::Normal || logo || ctrl || alt {
        return None;
    }
    match modified.raw() {
        keysyms::KEY_plus => Some(KeyboardAction::ResizeSize {
            axis: SplitAxis::Y,
            grow: true,
        }),
        keysyms::KEY_minus => Some(KeyboardAction::ResizeSize {
            axis: SplitAxis::Y,
            grow: false,
        }),
        keysyms::KEY_greater => Some(KeyboardAction::ResizeSize {
            axis: SplitAxis::X,
            grow: true,
        }),
        keysyms::KEY_less => Some(KeyboardAction::ResizeSize {
            axis: SplitAxis::X,
            grow: false,
        }),
        _ => None,
    }
}

fn modal_action(
    mode: InputMode,
    symbol: Keysym,
    logo: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<KeyboardAction> {
    if logo
        && !ctrl
        && !alt
        && (symbol.raw() == keysyms::KEY_Escape
            || (symbol.raw() == keysyms::KEY_bracketleft && !shift))
    {
        return Some(KeyboardAction::Mode(InputMode::Normal));
    }
    if mode == InputMode::Insert {
        return None;
    }
    if !logo && !alt {
        if let Some(direction) = window_direction(symbol) {
            return Some(match (ctrl, shift) {
                (false, false) => KeyboardAction::Focus(direction),
                (false, true) => KeyboardAction::Move(direction),
                (true, _) => KeyboardAction::Swallow,
            });
        }
    }
    if !logo && !alt && matches!(symbol.raw(), keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab) {
        return Some(if ctrl {
            KeyboardAction::MoveToTab { backwards: shift }
        } else {
            KeyboardAction::CycleWorkspace { backwards: shift }
        });
    }
    let action = if !logo && !ctrl && !alt {
        match symbol.raw() {
            keysyms::KEY_t if shift => KeyboardAction::CloseEmptyTab,
            keysyms::KEY_t => KeyboardAction::NewTab,
            keysyms::KEY_f if !shift => KeyboardAction::ToggleFullscreen,
            keysyms::KEY_v => KeyboardAction::Split(Some(SplitAxis::X)),
            keysyms::KEY_s => KeyboardAction::Split(Some(SplitAxis::Y)),
            keysyms::KEY_Escape => KeyboardAction::Split(None),
            keysyms::KEY_i => KeyboardAction::Mode(InputMode::Insert),
            _ => KeyboardAction::Swallow,
        }
    } else {
        KeyboardAction::Swallow
    };
    Some(action)
}

fn vt_key_action(
    symbols: &[Keysym],
    modified: Keysym,
    ctrl: bool,
    alt: bool,
    physical_f: Option<i32>,
) -> Option<NativeKeyAction> {
    let modified = modified.raw();
    if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12).contains(&modified) {
        return Some(NativeKeyAction::SwitchVt(
            (modified - keysyms::KEY_XF86Switch_VT_1 + 1) as i32,
        ));
    }
    if ctrl && alt {
        if let Some(raw) = symbols
            .iter()
            .map(|symbol| symbol.raw())
            .find(|raw| (keysyms::KEY_F1..=keysyms::KEY_F12).contains(raw))
        {
            return Some(NativeKeyAction::SwitchVt(
                (raw - keysyms::KEY_F1 + 1) as i32,
            ));
        }
        if let Some(vt) = physical_f {
            return Some(NativeKeyAction::SwitchVt(vt));
        }
    }
    None
}

fn session_key_action(
    raw: &[Keysym],
    logo: bool,
    shift: bool,
    ctrl: bool,
    alt: bool,
) -> Option<NativeKeyAction> {
    if !logo || ctrl || alt {
        return None;
    }
    if shift && (raw.contains(&keysyms::KEY_e.into()) || raw.contains(&keysyms::KEY_E.into())) {
        Some(NativeKeyAction::Quit)
    } else {
        None
    }
}

fn volume_key_action(raw: &[Keysym], modified: Keysym, evdev: Option<u32>) -> Option<Control> {
    std::iter::once(modified)
        .chain(raw.iter().copied())
        .find_map(|sym| match sym.raw() {
            keysyms::KEY_XF86AudioRaiseVolume => Some(Control::Raise),
            keysyms::KEY_XF86AudioLowerVolume => Some(Control::Lower),
            keysyms::KEY_XF86AudioMute => Some(Control::ToggleMute),
            _ => None,
        })
        .or_else(|| match evdev {
            // Linux KEY_MUTE, KEY_VOLUMEDOWN, KEY_VOLUMEUP.
            Some(113) => Some(Control::ToggleMute),
            Some(114) => Some(Control::Lower),
            Some(115) => Some(Control::Raise),
            _ => None,
        })
}

// Smithay's libinput backend passes the Linux evdev code plus the XKB offset.
fn physical_function_key(code: Keycode) -> Option<i32> {
    match code.raw().checked_sub(8)? {
        evdev @ 59..=68 => Some((evdev - 58) as i32),
        evdev @ 87..=88 => Some((evdev - 76) as i32),
        _ => None,
    }
}

fn physical_vt_modifiers(pressed: impl IntoIterator<Item = Keycode>) -> (bool, bool) {
    let mut ctrl = false;
    let mut alt = false;
    for code in pressed {
        match code.raw().checked_sub(8) {
            Some(29 | 97) => ctrl = true,
            Some(56 | 100) => alt = true,
            _ => (),
        }
    }
    (ctrl, alt)
}

impl ViWm {
    fn keyboard_event(&mut self, code: Keycode, key_state: KeyState, serial: Serial, time: u32) {
        if key_state == KeyState::Pressed {
            self.clear_activation_for_input();
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let (result, modifiers_changed) =
            keyboard.input_intercept(self, code, key_state, |state, modifiers, key| {
                if key_state == KeyState::Released {
                    return if state.intercepted_keys.remove(&code) {
                        FilterResult::Intercept(KeyboardAction::Swallow)
                    } else {
                        FilterResult::Forward
                    };
                }
                if state.intercepted_keys.contains(&code) {
                    return FilterResult::Intercept(KeyboardAction::Swallow);
                }
                if state.command_error.is_some() && !key.modified_sym().is_modifier_key() {
                    state.command_error = None;
                }
                #[cfg(feature = "test-privacy-shield")]
                if state.test_privacy_shield
                    && modifiers.logo
                    && !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.shift
                    && key
                        .raw_latin_sym_or_raw_current_sym()
                        .is_some_and(|sym| sym.raw() == keysyms::KEY_b)
                {
                    state.intercepted_keys.insert(code);
                    return FilterResult::Intercept(KeyboardAction::TestPrivacyShield);
                }
                let action = if state.native {
                    let physical_f = physical_function_key(code);
                    let physical = if physical_f.is_some() && !(modifiers.ctrl && modifiers.alt) {
                        physical_vt_modifiers(keyboard.pressed_keys())
                    } else {
                        (false, false)
                    };
                    let ctrl = modifiers.ctrl || physical.0;
                    let alt = modifiers.alt || physical.1;
                    let raw = key.raw_syms();
                    let action = vt_key_action(&raw, key.modified_sym(), ctrl, alt, physical_f)
                        .or_else(|| {
                            session_key_action(
                                &raw,
                                modifiers.logo,
                                modifiers.shift,
                                modifiers.ctrl,
                                modifiers.alt,
                            )
                        });
                    // Report only function-key attempts and VT requests, not client text.
                    if let Some(NativeKeyAction::SwitchVt(vt)) = action {
                        eprintln!("Native session: shortcut recognized for tty{vt}.");
                    } else if let Some(f) = physical_f.filter(|_| ctrl || alt) {
                        eprintln!(
                            "Native session: F{f} without VT chord (Ctrl={ctrl}, Alt={alt})."
                        );
                    }
                    action.map(KeyboardAction::Native)
                } else {
                    session_key_action(
                        &key.raw_syms(),
                        modifiers.logo,
                        modifiers.shift,
                        modifiers.ctrl,
                        modifiers.alt,
                    )
                    .filter(|action| *action == NativeKeyAction::Quit)
                    .map(KeyboardAction::Native)
                };
                let action = action.or_else(|| {
                    if state.picker.is_some() {
                        let sym = key
                            .raw_latin_sym_or_raw_current_sym()
                            .unwrap_or_else(|| key.modified_sym());
                        return Some(KeyboardAction::PickKey(
                            if sym.raw() == keysyms::KEY_Escape {
                                '\x1b'
                            } else {
                                sym.key_char().unwrap_or_default()
                            },
                        ));
                    }
                    if state.audio_control.is_none() {
                        return None;
                    }
                    let physical = state.native.then(|| code.raw().checked_sub(8)).flatten();
                    volume_key_action(&key.raw_syms(), key.modified_sym(), physical)
                        .map(KeyboardAction::Audio)
                });
                let action = action.or_else(|| {
                    if state.launcher_focus.is_some()
                        || state
                            .popup_grab
                            .as_ref()
                            .is_some_and(|grab| !grab.has_ended())
                    {
                        state.focus_prefix_started = None;
                        return None;
                    }
                    if launcher_shortcut(
                        key.modified_sym(),
                        modifiers.logo,
                        modifiers.ctrl,
                        modifiers.alt,
                        modifiers.shift,
                    ) {
                        state.focus_prefix_started = None;
                        state.modal_sequence = ModalSequence::Idle;
                        return Some(KeyboardAction::LaunchFuzzel(None));
                    }
                    if direct_command_shortcut(
                        key.modified_sym(),
                        modifiers.logo,
                        modifiers.ctrl,
                        modifiers.alt,
                    ) {
                        // Command text is an overlay on Insert, so both Escape
                        // and execution return directly to the client.
                        state.input_mode = InputMode::Insert;
                        state.focus_prefix_started = None;
                        state.modal_sequence = ModalSequence::Command(String::new());
                        return Some(KeyboardAction::Swallow);
                    }
                    if (modifiers.logo || modifiers.ctrl || modifiers.alt || modifiers.shift)
                        && state.modal_sequence.command().is_none()
                    {
                        let action = crate::appearance::with_bindings(|configured| {
                            if modifiers.logo
                                || (modifiers.ctrl && modifiers.shift)
                                || !configured.is_empty()
                            {
                                let symbol = key
                                    .raw_latin_sym_or_raw_current_sym()
                                    .unwrap_or_else(|| key.modified_sym());
                                bindings::lookup(
                                    configured,
                                    symbol,
                                    modifiers.logo,
                                    modifiers.ctrl,
                                    modifiers.alt,
                                    modifiers.shift,
                                )
                            } else {
                                None
                            }
                        });
                        if let Some(action) = action {
                            state.focus_prefix_started = None;
                            state.modal_sequence = ModalSequence::Idle;
                            return Some(action);
                        }
                    }
                    if state.input_mode == InputMode::Insert
                        && !modifiers.logo
                        && state.focus_prefix_started.is_none()
                        && state.modal_sequence.command().is_none()
                    {
                        return None;
                    }
                    let symbol = key
                        .raw_latin_sym_or_raw_current_sym()
                        .unwrap_or_else(|| key.modified_sym());
                    if let Some(action) = focus_prefix_action(
                        &mut state.focus_prefix_started,
                        symbol,
                        key.modified_sym(),
                        modifiers.logo,
                        !(modifiers.ctrl || modifiers.alt),
                        modifiers.shift,
                        time,
                    ) {
                        state.modal_sequence = ModalSequence::Idle;
                        return Some(action);
                    }
                    if state.input_mode == InputMode::Insert
                        && !modifiers.logo
                        && state.modal_sequence.command().is_none()
                    {
                        return None;
                    }
                    if state.input_mode == InputMode::Normal
                        || state.modal_sequence.command().is_some()
                    {
                        if let Some(action) = state.modal_sequence.handle(
                            symbol,
                            key.modified_sym(),
                            !(modifiers.logo || modifiers.ctrl || modifiers.alt),
                            modifiers.shift,
                        ) {
                            return Some(action);
                        }
                    }
                    normal_resize_action(
                        state.input_mode,
                        key.modified_sym(),
                        modifiers.logo,
                        modifiers.ctrl,
                        modifiers.alt,
                    )
                    .or_else(|| {
                        modal_action(
                            state.input_mode,
                            symbol,
                            modifiers.logo,
                            modifiers.ctrl,
                            modifiers.alt,
                            modifiers.shift,
                        )
                    })
                });
                if let Some(action) = action {
                    state.intercepted_keys.insert(code);
                    FilterResult::Intercept(action)
                } else {
                    FilterResult::Forward
                }
            });
        let action = match result {
            FilterResult::Forward => {
                if let Some(focus) = keyboard.current_focus() {
                    self.record_popup_input(serial, &focus);
                    self.record_activation_input(serial, &focus, key_state == KeyState::Pressed);
                }
                keyboard.input_forward(self, code, key_state, serial, time, modifiers_changed);
                return;
            }
            FilterResult::Intercept(action) => action,
        };
        if modifiers_changed {
            if let Some(focus) = keyboard.current_focus() {
                // Focus can move with a modifier still held. The next client
                // must receive its release state, even if we swallow the key.
                let seat = self.seat.clone();
                focus.modifiers(&seat, self, keyboard.modifier_state(), serial);
            }
        }
        match action {
            KeyboardAction::Audio(control) => {
                // The worker publishes availability via the same channel.
                // Do not queue media keys while the audio server is absent.
                if self.volume.is_some() {
                    if let Some(sender) = &self.audio_control {
                        if let Err(error) = sender.send(control) {
                            eprintln!("Audio key request dropped: {error}");
                        }
                    }
                }
            }
            KeyboardAction::Mode(mode) => {
                self.modal_sequence = ModalSequence::Idle;
                self.input_mode = mode;
            }
            KeyboardAction::Focus(direction) => self.select_neighbor(direction, false, time),
            KeyboardAction::Move(direction) => self.select_neighbor(direction, true, time),
            KeyboardAction::ResizeSize { axis, grow } => self.resize_focused_size(axis, grow, time),
            KeyboardAction::Equalize => self.equalize_tiles(time),
            KeyboardAction::Split(axis) => self.tab_mut().next_split = axis,
            KeyboardAction::NewTab => self.new_tab(time),
            KeyboardAction::SelectWorkspace(number) => self.select_workspace_number(number, time),
            KeyboardAction::MoveToWorkspace(number) => self.move_focused_to_workspace(number, time),
            KeyboardAction::CycleTab { backwards } => self.cycle_tab(backwards, time),
            KeyboardAction::CycleWorkspace { backwards } => self.cycle_workspace(backwards, time),
            KeyboardAction::MoveToTab { backwards } => self.move_focused_to_tab(backwards, time),
            KeyboardAction::MoveWindowToNewTab => self.move_focused_to_new_tab(time),
            KeyboardAction::SplitToTab { axis, number } => {
                self.move_focused_to_numbered_tab(axis, number, time)
            }
            KeyboardAction::PickWindow => self.start_pick(),
            KeyboardAction::PickKey(key) => self.pick_key(key),
            KeyboardAction::ListWindows => crate::startup::launch_window_picker(self),
            KeyboardAction::CompleteCommand => crate::startup::launch_command_completion(self),
            KeyboardAction::MoveToAdjacentInner { backwards } => {
                self.move_to_adjacent_inner(backwards, time)
            }
            KeyboardAction::CloseEmptyTab => self.close_empty_tab(time),
            KeyboardAction::CloseFocusedWindow => {
                if !self.close_focused_window() {
                    self.command_error = Some("No focused window");
                }
            }
            KeyboardAction::CloseTab => self.close_scope(false, time),
            KeyboardAction::CloseWorkspace => self.close_scope(true, time),
            KeyboardAction::UnknownCommand => self.command_error = Some("Unknown command"),
            KeyboardAction::LaunchFuzzel(placement) => {
                crate::startup::launch_fuzzel(self, placement)
            }
            KeyboardAction::LaunchTerminal => crate::startup::launch_terminal(self),
            KeyboardAction::ReloadConfig => match crate::appearance::reload() {
                Ok(height_changed) => {
                    if height_changed {
                        let outputs: Vec<_> = self.space.outputs().cloned().collect();
                        for output in outputs {
                            self.retile_output(&output);
                        }
                        self.refresh_pointer(time);
                    }
                    eprintln!("Configuration reloaded.");
                }
                Err(error) => {
                    self.command_error = Some("Config reload failed");
                    crate::error::report("Configuration reload failed", &error);
                }
            },
            KeyboardAction::ToggleFullscreen => self.toggle_fullscreen(time),
            KeyboardAction::ToggleFloating => self.toggle_floating(time),
            KeyboardAction::ToggleMinimize => self.toggle_minimize(time),
            KeyboardAction::FocusLayer => self.focus_layer(time),
            KeyboardAction::Native(action) => {
                self.picker = None;
                self.focus_prefix_started = None;
                self.modal_sequence = ModalSequence::Idle;
                if action == NativeKeyAction::Quit && !self.native {
                    self.loop_signal.stop();
                } else if action == NativeKeyAction::Quit || self.native_action.is_none() {
                    self.native_action = Some(action);
                }
            }
            #[cfg(feature = "test-privacy-shield")]
            KeyboardAction::TestPrivacyShield => {
                self.hide_desktop(serial, time);
                eprintln!("Privacy shield CI fixture active.");
            }
            KeyboardAction::Swallow => {}
        }
    }

    pub(crate) fn hide_desktop(&mut self, serial: Serial, time: u32) {
        use smithay::wayland::selection::{
            data_device::set_data_device_focus, primary_selection::set_primary_focus,
        };

        self.desktop_hidden = true;
        self.refresh_idle_inhibition();
        self.clear_retained_clipboard();
        self.release_pressed_keys(time);
        self.close_launcher();
        crate::startup::stop_fuzzel(self);
        self.set_window_focus(None, serial);
        // Clearing keyboard focus does not always call SeatHandler::focus_changed.
        set_data_device_focus(&self.display_handle, &self.seat, None);
        set_primary_focus(&self.display_handle, &self.seat, None);
        let pointer = self.seat.get_pointer().unwrap();
        pointer.unset_grab(self, serial, time);
        pointer.motion(
            self,
            None,
            &MotionEvent {
                location: pointer.current_location(),
                serial,
                time,
            },
        );
        pointer.frame(self);
    }

    pub(crate) fn release_pressed_keys(&mut self, time: u32) {
        self.picker = None;
        self.clear_activation();
        self.command_error = None;
        self.focus_prefix_started = None;
        self.modal_sequence = ModalSequence::Idle;
        self.dismiss_popup_grab(time);
        self.isolate_ime_from_lock();
        if let Some(keyboard) = self.seat.get_keyboard() {
            if self.desktop_hidden && self.ime_enabled {
                // Clear the focus before synthetic releases. Forwarding to
                // no client still clears Smithay's forwarded-pressed set;
                // intercepting releases would leave stale lock keycodes in
                // the next application's keyboard-enter event.
                keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
            }
            for code in keyboard.pressed_keys() {
                self.keyboard_event(code, KeyState::Released, SERIAL_COUNTER.next_serial(), time);
            }
        }
        self.intercepted_keys.clear();
        self.popup_input.clear();
    }

    fn reconcile_pointer_target(&mut self, time: u32) {
        let pointer = self.seat.get_pointer().unwrap();
        if !pointer.is_grabbed() {
            let under = self.surface_under(pointer.current_location());
            if pointer.current_focus().as_ref() != under.as_ref().map(|(surface, _)| surface) {
                self.refresh_pointer(time);
            }
        }
    }

    /// Focus follows genuine pointer movement, not scene updates or a
    /// compositor-initiated warp. Do not switch keyboard focus while a
    /// popup, drag, launcher, lock or command owns input.
    fn focus_hovered_window(&mut self, serial: Serial) {
        if self.picker.is_some() {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        let keyboard = self.seat.get_keyboard().unwrap();
        if self.desktop_hidden
            || self.launcher_focus.is_some()
            || pointer.is_grabbed()
            || (keyboard.is_grabbed() && !self.ime_has_grab())
            || self.modal_sequence.command().is_some()
        {
            return;
        }
        let Some(surface) = pointer.current_focus() else {
            return;
        };
        let focused = keyboard.current_focus();
        if focused.as_ref() == Some(&surface) {
            return;
        }
        let root = self.popup_window_root(&surface);
        if focused.as_ref() == Some(&root) {
            return;
        }
        let Some((output, index, window)) = self.workspaces.locate_window(&root) else {
            return;
        };
        if self
            .workspaces
            .get(output)
            .is_none_or(|owner| owner.active_tab != index)
            || self.space.element_location(window).is_none()
        {
            return;
        }
        let output = output.clone();
        let window = window.clone();
        if !self.activate_workspace(&output) {
            return;
        }
        self.clear_activation();
        self.raise_window(&window);
        self.set_window_focus(Some(root), serial);
        for top in self.space.elements().filter_map(|window| window.toplevel()) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        // Smithay's ended grab restores the old pointer position and consumes
        // the first motion. Retire it before dispatching that event.
        if self
            .popup_grab
            .as_ref()
            .is_some_and(|grab| grab.has_ended())
        {
            self.dismiss_popup_grab(Clock::<Monotonic>::new().now().as_millis());
        }
        // Count backend keyboard/pointer input, including consumed WM shortcuts.
        // Synthetic releases during VT handoff bypass this method.
        if matches!(
            &event,
            InputEvent::Keyboard { .. }
                | InputEvent::PointerMotion { .. }
                | InputEvent::PointerMotionAbsolute { .. }
                | InputEvent::PointerButton { .. }
                | InputEvent::PointerAxis { .. }
        ) {
            self.idle_notifier.notify_activity(&self.seat);
        }
        if self.desktop_hidden {
            if let InputEvent::Keyboard { event, .. } = event {
                self.lock_key(
                    event.key_code(),
                    event.state(),
                    SERIAL_COUNTER.next_serial(),
                    event.time_msec(),
                );
            }
            return;
        }
        if matches!(&event, InputEvent::PointerButton { .. }) {
            self.picker = None;
        }
        match event {
            InputEvent::Keyboard { event, .. } => self.keyboard_event(
                event.key_code(),
                event.state(),
                SERIAL_COUNTER.next_serial(),
                event.time_msec(),
            ),
            InputEvent::PointerMotion { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let Some(pos) = crate::output::clamp_pointer(
                    self.pointer_geometry(),
                    pointer.current_location() + event.delta(),
                ) else {
                    return;
                };
                let under = self.surface_under(pos);
                let serial = SERIAL_COUNTER.next_serial();
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
                self.sync_cursor_output();
                self.focus_hovered_window(serial);
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let Some(output_geo) = crate::output::combined_bounds(self.pointer_geometry())
                else {
                    return;
                };
                let Some(pos) = crate::output::clamp_pointer(
                    self.pointer_geometry(),
                    event.position_transformed(output_geo.size) + output_geo.loc.to_f64(),
                ) else {
                    return;
                };

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();

                let under = self.surface_under(pos);

                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
                self.sync_cursor_output();
                self.focus_hovered_window(serial);
            }
            InputEvent::PointerButton { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();

                let serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();
                if button_state == ButtonState::Pressed {
                    self.clear_activation_for_input();
                    self.command_error = None;
                    self.reconcile_pointer_target(event.time_msec());
                    self.focus_prefix_started = None;
                }

                if ButtonState::Pressed == button_state
                    && !pointer.is_grabbed()
                    && self.launcher_focus.is_none()
                    && self
                        .passive_surface_under(pointer.current_location())
                        .is_none()
                    && !self.on_toolbar(pointer.current_location())
                {
                    let output = self
                        .space
                        .output_under(pointer.current_location())
                        .next()
                        .cloned();
                    if let Some(output) = output {
                        self.activate_workspace(&output);
                    }
                    if let Some(window) = self
                        .window_surface_under(pointer.current_location())
                        .map(|(w, _, _)| w.clone())
                    {
                        self.raise_window(&window);
                        self.set_window_focus(
                            Some(window.toplevel().unwrap().wl_surface().clone()),
                            serial,
                        );
                        self.space.elements().for_each(|window| {
                            let top = window.toplevel().unwrap();
                            if top.is_initial_configure_sent() {
                                top.send_pending_configure();
                            }
                        });
                    } else {
                        self.space.elements().for_each(|window| {
                            window.set_activated(false);
                            let top = window.toplevel().unwrap();
                            if top.is_initial_configure_sent() {
                                top.send_pending_configure();
                            }
                        });
                        self.set_window_focus(None, serial);
                    }
                };

                if let Some(focus) = pointer.current_focus() {
                    self.record_popup_input(serial, &focus);
                    self.record_activation_input(
                        serial,
                        &focus,
                        button_state == ButtonState::Pressed,
                    );
                }
                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerAxis { event, .. } => {
                self.reconcile_pointer_target(event.time_msec());
                let source = event.source();

                let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
                    event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.
                });
                let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
                    event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.
                });
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_amount_discrete {
                        frame = frame.v120(Axis::Horizontal, discrete as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_amount_discrete {
                        frame = frame.v120(Axis::Vertical, discrete as i32);
                    }
                }

                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{session_key_action, vt_key_action, Keysym, NativeKeyAction};
    use smithay::input::keyboard::keysyms;

    fn shortcut(raw: u32, ctrl: bool, alt: bool) -> Option<NativeKeyAction> {
        let symbol = Keysym::from(raw);
        vt_key_action(&[symbol], symbol, ctrl, alt, None)
    }

    #[test]
    fn command_completion_filters_context_and_excludes_current_tab() {
        let rows = |text| super::completion_rows(text, 2, 3, &[1, 7, 9]).0;
        assert!(rows("").contains(&"sp".into()));
        assert!(rows("").contains(&"move_to_next_tab".into()));
        assert_eq!(rows("sp "), ["t"]);
        assert_eq!(rows("vsp t "), ["1", "3"]);
        assert_eq!(rows("vsp t 3"), ["3"]);
        assert!(rows("sp t 2").is_empty());
        assert!(rows("sp t 99").is_empty());
        assert_eq!(rows("ws "), ["1", "7", "9"]);
        assert_eq!(rows("move 7"), ["7"]);
        assert_eq!(rows("relo"), ["reload", "reload_config"]);
        for name in super::bindings::NAMED_COMMANDS {
            assert!(super::bindings::named_action(name).is_some());
        }
    }

    #[test]
    fn audio_keysyms_and_native_evdev_fallback_only_match_audio_keys() {
        use super::{volume_key_action, Control};
        let no_symbol = Keysym::from(keysyms::KEY_NoSymbol);
        assert_eq!(
            volume_key_action(&[], keysyms::KEY_XF86AudioRaiseVolume.into(), None),
            Some(Control::Raise)
        );
        assert_eq!(
            volume_key_action(&[keysyms::KEY_XF86AudioLowerVolume.into()], no_symbol, None),
            Some(Control::Lower)
        );
        assert_eq!(
            volume_key_action(&[], no_symbol, Some(113)),
            Some(Control::ToggleMute)
        );
        assert_eq!(
            volume_key_action(&[], no_symbol, Some(114)),
            Some(Control::Lower)
        );
        assert_eq!(
            volume_key_action(&[], no_symbol, Some(115)),
            Some(Control::Raise)
        );
        assert_eq!(
            volume_key_action(&[], keysyms::KEY_F1.into(), Some(59)),
            None
        );
    }

    #[test]
    fn window_navigation_is_modal() {
        use super::{modal_action, Direction, InputMode, KeyboardAction, SplitAxis};
        let key = |mode, raw: u32, logo| modal_action(mode, raw.into(), logo, false, false, false);
        assert_eq!(key(InputMode::Insert, keysyms::KEY_h, false), None);
        assert_eq!(key(InputMode::Insert, keysyms::KEY_v, false), None);
        assert_eq!(key(InputMode::Insert, keysyms::KEY_q, false), None);
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_q, false),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(
            modal_action(
                InputMode::Normal,
                keysyms::KEY_q.into(),
                false,
                false,
                false,
                true
            ),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_v, false),
            Some(KeyboardAction::Split(Some(SplitAxis::X)))
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_s, false),
            Some(KeyboardAction::Split(Some(SplitAxis::Y)))
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_Escape, false),
            Some(KeyboardAction::Split(None))
        );
        assert_eq!(
            key(InputMode::Insert, keysyms::KEY_Escape, true),
            Some(KeyboardAction::Mode(InputMode::Normal))
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_h, false),
            Some(KeyboardAction::Focus(Direction::Left))
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_i, false),
            Some(KeyboardAction::Mode(InputMode::Insert))
        );
        assert_eq!(
            key(InputMode::Normal, keysyms::KEY_a, false),
            Some(KeyboardAction::Swallow)
        );
    }

    #[test]
    fn vim_tab_prefix_survives_shift_but_is_consumed_by_the_next_key() {
        use super::{KeyboardAction, ModalSequence};
        let mut seq = ModalSequence::default();
        let mut key =
            |raw: u32, modified: u32, shift| seq.handle(raw.into(), modified.into(), true, shift);
        let g = keysyms::KEY_g;
        let t = keysyms::KEY_t;
        assert_eq!(key(g, g, false), Some(KeyboardAction::Swallow));
        assert_eq!(
            key(t, t, false),
            Some(KeyboardAction::CycleTab { backwards: false })
        );
        assert_eq!(key(g, g, false), Some(KeyboardAction::Swallow));
        assert_eq!(
            key(keysyms::KEY_Shift_L, keysyms::KEY_Shift_L, true),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(
            key(t, keysyms::KEY_T, true),
            Some(KeyboardAction::CycleTab { backwards: true })
        );
        assert_eq!(key(g, g, false), Some(KeyboardAction::Swallow));
        assert_eq!(
            key(t, keysyms::KEY_Escape, false),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(key(t, t, false), None);
    }

    #[test]
    fn tab_split_commands_require_the_t_argument_and_one_number() {
        use super::{parse_tab_split, KeyboardAction, SplitAxis};
        assert_eq!(
            parse_tab_split("sp t 3"),
            Some(KeyboardAction::SplitToTab {
                axis: SplitAxis::Y,
                number: 3,
            })
        );
        assert_eq!(
            parse_tab_split("vsp t 2"),
            Some(KeyboardAction::SplitToTab {
                axis: SplitAxis::X,
                number: 2,
            })
        );
        for invalid in ["sp", "sp 2", "sp t", "sp t -1", "vsp t 1 extra", "tab t 2"] {
            assert_eq!(parse_tab_split(invalid), None);
        }
    }

    #[test]
    fn a_window_close_requires_exact_command_and_enter() {
        use super::{KeyboardAction, ModalSequence};
        let mut seq = ModalSequence::default();
        let q = keysyms::KEY_q;
        let colon = keysyms::KEY_colon;
        let enter = keysyms::KEY_Return;
        let esc = keysyms::KEY_Escape;
        let x = keysyms::KEY_x;
        let mut key = |sym: u32| seq.handle(sym.into(), sym.into(), true, false);
        assert_eq!(key(q), None);
        for keys in [[colon, q, esc, enter], [colon, q, x, enter]] {
            for sym in keys {
                assert_ne!(key(sym), Some(KeyboardAction::CloseFocusedWindow));
            }
        }
        for sym in [colon, q, x, keysyms::KEY_BackSpace] {
            assert_eq!(key(sym), Some(KeyboardAction::Swallow));
        }
        assert_eq!(key(enter), Some(KeyboardAction::CloseFocusedWindow));
        assert_eq!(key(enter), None);
    }

    #[test]
    fn empty_backspace_cancels_and_only_confirmed_exit_quits() {
        use super::{KeyboardAction, ModalSequence, NativeKeyAction};
        let mut seq = ModalSequence::default();
        let mut key = |sym: u32| seq.handle(sym.into(), sym.into(), true, false);
        let colon = keysyms::KEY_colon;
        let back = keysyms::KEY_BackSpace;
        let enter = keysyms::KEY_Return;
        assert_eq!(key(colon), Some(KeyboardAction::Swallow));
        assert_eq!(key(back), Some(KeyboardAction::Swallow));
        assert_eq!(key(enter), None);
        for sym in [colon, keysyms::KEY_e, back, back] {
            assert_eq!(key(sym), Some(KeyboardAction::Swallow));
        }
        assert_eq!(key(enter), None);
        for sym in [
            colon,
            keysyms::KEY_e,
            keysyms::KEY_x,
            keysyms::KEY_i,
            keysyms::KEY_t,
        ] {
            assert_eq!(key(sym), Some(KeyboardAction::Swallow));
        }
        assert_eq!(
            key(enter),
            Some(KeyboardAction::Native(NativeKeyAction::Quit))
        );
    }

    #[test]
    fn only_an_unknown_confirmed_command_reports_an_error() {
        use super::{KeyboardAction, ModalSequence};
        let mut seq = ModalSequence::default();
        let mut key = |sym: u32| seq.handle(sym.into(), sym.into(), true, false);
        let colon = keysyms::KEY_colon;
        let enter = keysyms::KEY_Return;
        let bad = keysyms::KEY_z;
        let esc = keysyms::KEY_Escape;
        key(colon);
        assert_eq!(key(enter), Some(KeyboardAction::Swallow));
        key(colon);
        key(bad);
        assert_eq!(key(esc), Some(KeyboardAction::Swallow));
        key(colon);
        key(bad);
        assert_eq!(key(enter), Some(KeyboardAction::UnknownCommand));
        assert_eq!(key(enter), None);
    }

    #[test]
    fn workspace_commands_distinguish_new_launch_and_numbered_selection() {
        use super::{KeyboardAction, ModalSequence};
        let command = |text: &str| {
            let mut sequence = ModalSequence::default();
            sequence.handle(
                keysyms::KEY_colon.into(),
                keysyms::KEY_colon.into(),
                true,
                false,
            );
            for ch in text.chars() {
                let sym = (ch as u32).into();
                sequence.handle(sym, sym, true, false);
            }
            sequence.handle(
                keysyms::KEY_Return.into(),
                keysyms::KEY_Return.into(),
                true,
                false,
            )
        };
        assert_eq!(
            command("ws"),
            Some(KeyboardAction::LaunchFuzzel(Some(
                crate::launch_route::LaunchPlacement::Workspace
            )))
        );
        assert_eq!(
            command("tab"),
            Some(KeyboardAction::LaunchFuzzel(Some(
                crate::launch_route::LaunchPlacement::Tab
            )))
        );
        assert_eq!(
            command("tabdetach"),
            Some(KeyboardAction::MoveWindowToNewTab)
        );
        assert_eq!(
            command("move_window_to_new_tab"),
            Some(KeyboardAction::MoveWindowToNewTab)
        );
        assert_eq!(command("tabc"), Some(KeyboardAction::CloseTab));
        assert_eq!(command("qa"), Some(KeyboardAction::CloseWorkspace));
        assert_eq!(command("close_tab"), Some(KeyboardAction::CloseTab));
        assert_eq!(
            command("close_workspace"),
            Some(KeyboardAction::CloseWorkspace)
        );
        assert_eq!(command("pick"), Some(KeyboardAction::PickWindow));
        assert_eq!(command("ls"), Some(KeyboardAction::ListWindows));
        assert_eq!(command("list_windows"), Some(KeyboardAction::ListWindows));
        assert_eq!(command("ws 42"), Some(KeyboardAction::SelectWorkspace(42)));
        assert_eq!(
            command("move 42"),
            Some(KeyboardAction::MoveToWorkspace(42))
        );
        assert_eq!(
            command("workspace_7"),
            Some(KeyboardAction::SelectWorkspace(7))
        );
        for invalid in ["ws 0", "ws -1", "ws x", "ws 4294967296", "tab 0", "app"] {
            assert_eq!(command(invalid), Some(KeyboardAction::UnknownCommand));
        }
    }

    #[test]
    fn launcher_requires_the_exact_confirmed_new_command() {
        use super::{KeyboardAction, ModalSequence};
        let mut seq = ModalSequence::default();
        let new = [
            keysyms::KEY_colon,
            keysyms::KEY_n,
            keysyms::KEY_e,
            keysyms::KEY_w,
        ];
        let mut key = |sym: u32| seq.handle(sym.into(), sym.into(), true, false);
        for invalid in [keysyms::KEY_Escape, keysyms::KEY_x, keysyms::KEY_space] {
            for sym in new.into_iter().chain([invalid, keysyms::KEY_Return]) {
                assert_ne!(key(sym), Some(KeyboardAction::LaunchFuzzel(None)));
            }
        }
        for sym in new {
            assert_eq!(key(sym), Some(KeyboardAction::Swallow));
        }
        assert_eq!(
            key(keysyms::KEY_Return),
            Some(KeyboardAction::LaunchFuzzel(None))
        );
        assert_eq!(key(keysyms::KEY_Return), None);
    }

    #[test]
    fn direct_command_requires_super_and_the_modified_colon_symbol() {
        use super::direct_command_shortcut;
        let colon = keysyms::KEY_colon.into();
        assert!(direct_command_shortcut(colon, true, false, false));
        assert!(!direct_command_shortcut(colon, false, false, false));
        assert!(!direct_command_shortcut(colon, true, true, false));
        assert!(!direct_command_shortcut(colon, true, false, true));
        assert!(!direct_command_shortcut(
            keysyms::KEY_semicolon.into(),
            true,
            false,
            false
        ));
    }

    #[test]
    fn super_bracket_and_super_escape_enter_normal_mode() {
        use super::{modal_action, InputMode, KeyboardAction};
        let key = |sym: u32, logo, ctrl, alt, shift| {
            modal_action(InputMode::Insert, sym.into(), logo, ctrl, alt, shift)
        };
        for sym in [keysyms::KEY_Escape, keysyms::KEY_bracketleft] {
            assert_eq!(
                key(sym, true, false, false, false),
                Some(KeyboardAction::Mode(InputMode::Normal))
            );
        }
        let bracket = keysyms::KEY_bracketleft;
        assert_eq!(key(bracket, false, false, false, false), None);
        assert_eq!(key(bracket, false, true, false, false), None);
        assert_eq!(key(bracket, true, true, false, false), None);
        assert_eq!(key(bracket, true, false, true, false), None);
        assert_eq!(key(bracket, true, false, false, true), None);
    }

    #[test]
    fn focus_prefix_is_one_shot_and_expires_without_a_timer() {
        use super::{focus_prefix_action, Direction, KeyboardAction, FOCUS_PREFIX_MS};
        let mut started = None;
        let mut key = |sym: u32, logo, unmodified, time| {
            focus_prefix_action(
                &mut started,
                sym.into(),
                sym.into(),
                logo,
                unmodified,
                false,
                time,
            )
        };
        assert_eq!(key(keysyms::KEY_w, false, true, 0), None);
        assert_eq!(
            key(keysyms::KEY_w, true, true, 1),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(
            key(keysyms::KEY_l, false, true, 10),
            Some(KeyboardAction::Focus(Direction::Right))
        );
        assert_eq!(key(keysyms::KEY_h, false, true, 11), None);
        key(keysyms::KEY_w, true, true, 12);
        assert_eq!(
            key(keysyms::KEY_Escape, false, true, 13),
            Some(KeyboardAction::Swallow)
        );
        assert_eq!(key(keysyms::KEY_h, false, true, 14), None);
        key(keysyms::KEY_w, true, true, 15);
        assert_eq!(key(keysyms::KEY_x, false, true, 16), None);
        assert_eq!(key(keysyms::KEY_h, false, true, 17), None);
        key(keysyms::KEY_w, true, true, 18);
        assert_eq!(key(keysyms::KEY_h, false, true, 18 + FOCUS_PREFIX_MS), None);
        key(keysyms::KEY_w, true, true, u32::MAX);
        assert_eq!(
            key(keysyms::KEY_h, true, true, 2),
            Some(KeyboardAction::Focus(Direction::Left))
        );
    }

    #[test]
    fn window_prefix_moves_tiles_with_shift_and_is_one_shot() {
        use super::{focus_prefix_action, Direction, KeyboardAction, FOCUS_PREFIX_MS};
        for (raw, shifted, direction) in [
            (keysyms::KEY_h, keysyms::KEY_H, Direction::Left),
            (keysyms::KEY_j, keysyms::KEY_J, Direction::Down),
            (keysyms::KEY_k, keysyms::KEY_K, Direction::Up),
            (keysyms::KEY_l, keysyms::KEY_L, Direction::Right),
        ] {
            let mut started = None;
            let mut key = |raw: u32, modified: u32, logo, plain, shift, time| {
                focus_prefix_action(
                    &mut started,
                    raw.into(),
                    modified.into(),
                    logo,
                    plain,
                    shift,
                    time,
                )
            };
            assert_eq!(key(raw, shifted, false, true, true, 0), None);
            assert_eq!(
                key(keysyms::KEY_w, keysyms::KEY_w, true, true, false, 1),
                Some(KeyboardAction::Swallow)
            );
            // Pressing Shift after releasing Super+w must not consume the chord.
            assert_eq!(
                key(
                    keysyms::KEY_Shift_L,
                    keysyms::KEY_Shift_L,
                    false,
                    true,
                    true,
                    2
                ),
                None
            );
            assert_eq!(
                key(raw, shifted, false, true, true, 3),
                Some(KeyboardAction::Move(direction))
            );
            assert_eq!(key(raw, shifted, false, true, true, 4), None);
            key(keysyms::KEY_w, keysyms::KEY_w, true, true, false, 5);
            assert_eq!(
                key(raw, shifted, false, true, true, 5 + FOCUS_PREFIX_MS),
                None
            );
            key(keysyms::KEY_w, keysyms::KEY_w, true, true, false, 1600);
            assert_eq!(key(raw, shifted, false, false, true, 1601), None);
            assert_eq!(key(raw, shifted, false, true, true, 1602), None);
        }
    }

    #[test]
    fn normal_resize_uses_modified_symbols_without_a_prefix() {
        use super::{normal_resize_action, InputMode, KeyboardAction, SplitAxis};
        for (symbol, axis, grow) in [
            (keysyms::KEY_plus, SplitAxis::Y, true),
            (keysyms::KEY_minus, SplitAxis::Y, false),
            (keysyms::KEY_greater, SplitAxis::X, true),
            (keysyms::KEY_less, SplitAxis::X, false),
        ] {
            let symbol = symbol.into();
            let expected = Some(KeyboardAction::ResizeSize { axis, grow });
            for _ in 0..3 {
                assert_eq!(
                    normal_resize_action(InputMode::Normal, symbol, false, false, false),
                    expected
                );
            }
            assert_eq!(
                normal_resize_action(InputMode::Insert, symbol, false, false, false),
                None
            );
            assert_eq!(
                normal_resize_action(InputMode::Normal, symbol, true, false, false),
                None
            );
            assert_eq!(
                normal_resize_action(InputMode::Normal, symbol, false, true, false),
                None
            );
            assert_eq!(
                normal_resize_action(InputMode::Normal, symbol, false, false, true),
                None
            );
        }
    }

    #[test]
    fn window_prefix_still_equalizes_but_does_not_resize() {
        use super::{focus_prefix_action, KeyboardAction};
        let mut started = Some(1);
        assert_eq!(
            focus_prefix_action(
                &mut started,
                keysyms::KEY_equal.into(),
                keysyms::KEY_equal.into(),
                false,
                true,
                false,
                2
            ),
            Some(KeyboardAction::Equalize)
        );
        for (raw, modified, shift) in [
            (keysyms::KEY_equal, keysyms::KEY_plus, true),
            (keysyms::KEY_minus, keysyms::KEY_minus, false),
            (keysyms::KEY_period, keysyms::KEY_greater, true),
            (keysyms::KEY_comma, keysyms::KEY_less, true),
        ] {
            let mut started = Some(1);
            assert_eq!(
                focus_prefix_action(
                    &mut started,
                    raw.into(),
                    modified.into(),
                    false,
                    true,
                    shift,
                    2
                ),
                None
            );
        }
    }

    #[test]
    fn moving_between_tabs_requires_control_in_normal_mode() {
        use super::{modal_action, InputMode, KeyboardAction};
        let key = |mode, ctrl, shift| {
            modal_action(mode, keysyms::KEY_Tab.into(), false, ctrl, false, shift)
        };
        assert_eq!(key(InputMode::Insert, true, false), None);
        for backwards in [false, true] {
            assert_eq!(
                key(InputMode::Normal, false, backwards),
                Some(KeyboardAction::CycleWorkspace { backwards })
            );
            assert_eq!(
                key(InputMode::Normal, true, backwards),
                Some(KeyboardAction::MoveToTab { backwards })
            );
        }
    }

    #[test]
    fn modified_directions_move_only_in_normal_mode() {
        use super::{modal_action, Direction, InputMode, KeyboardAction};
        for (raw, direction) in [
            (keysyms::KEY_h, Direction::Left),
            (keysyms::KEY_j, Direction::Down),
            (keysyms::KEY_k, Direction::Up),
            (keysyms::KEY_l, Direction::Right),
        ] {
            assert_eq!(
                modal_action(InputMode::Normal, raw.into(), false, false, false, true),
                Some(KeyboardAction::Move(direction))
            );
            assert_eq!(
                modal_action(InputMode::Insert, raw.into(), false, false, false, true),
                None
            );
            assert_eq!(
                modal_action(InputMode::Normal, raw.into(), false, true, false, false),
                Some(KeyboardAction::Swallow)
            );
            assert_eq!(
                modal_action(InputMode::Insert, raw.into(), false, true, false, false),
                None
            );
        }
    }

    #[test]
    fn launcher_shortcut_only_matches_plain_alt_space() {
        use super::launcher_shortcut;
        let space = keysyms::KEY_space.into();
        assert!(launcher_shortcut(space, false, false, true, false));
        for (logo, ctrl, alt, shift) in [
            (true, false, true, false),
            (false, true, true, false),
            (false, false, false, false),
            (false, false, true, true),
        ] {
            assert!(!launcher_shortcut(space, logo, ctrl, alt, shift));
        }
        assert!(!launcher_shortcut(
            keysyms::KEY_a.into(),
            false,
            false,
            true,
            false
        ));
    }

    #[test]
    fn native_vt_shortcuts_cover_all_twelve_consoles() {
        for offset in 0..12 {
            let expected = Some(NativeKeyAction::SwitchVt((offset + 1) as i32));
            assert_eq!(shortcut(keysyms::KEY_F1 + offset, true, true), expected);
            assert_eq!(
                shortcut(keysyms::KEY_XF86Switch_VT_1 + offset, false, false),
                expected
            );
        }
        assert_eq!(shortcut(keysyms::KEY_F2, false, false), None);
        assert_eq!(shortcut(keysyms::KEY_F13, true, true), None);
    }

    #[test]
    fn native_vt_fallback_uses_the_physical_function_row() {
        use super::{physical_function_key, physical_vt_modifiers};
        let altgr = keysyms::KEY_ISO_Level3_Shift.into();
        for (vt, evdev) in (1..=12).zip((59..=68).chain(87..=88)) {
            let f = physical_function_key((evdev + 8_u32).into());
            assert_eq!(f, Some(vt));
            let (ctrl, alt) = physical_vt_modifiers([37_u32.into(), 108_u32.into()]);
            assert_eq!(
                vt_key_action(&[altgr], altgr, ctrl, alt, f),
                Some(NativeKeyAction::SwitchVt(vt))
            );
            assert_eq!(vt_key_action(&[altgr], altgr, ctrl, false, f), None);
            assert_eq!(vt_key_action(&[altgr], altgr, false, alt, f), None);
        }
        assert_eq!(physical_function_key(0_u32.into()), None);
        assert_eq!(physical_function_key((183_u32 + 8).into()), None);
        assert_eq!(
            physical_vt_modifiers([50_u32.into(), 133_u32.into()]),
            (false, false)
        );
    }

    #[test]
    fn native_session_keeps_normal_f12_and_uses_explicit_controls() {
        let f12 = keysyms::KEY_F12.into();
        assert_eq!(vt_key_action(&[f12], f12, false, false, Some(12)), None);
        assert_eq!(
            vt_key_action(&[f12], f12, true, true, Some(12)),
            Some(NativeKeyAction::SwitchVt(12))
        );
        let escape = [keysyms::KEY_Escape.into()];
        let enter = [keysyms::KEY_Return.into()];
        assert_eq!(session_key_action(&escape, true, false, false, false), None);
        assert_eq!(session_key_action(&escape, true, true, false, false), None);
        assert_eq!(
            session_key_action(&[keysyms::KEY_e.into()], true, true, false, false),
            Some(NativeKeyAction::Quit)
        );
        assert_eq!(
            session_key_action(&[keysyms::KEY_e.into()], true, false, false, false),
            None
        );
        assert_eq!(session_key_action(&enter, false, false, false, false), None);
        assert_eq!(session_key_action(&enter, true, false, false, false), None);
    }
}
