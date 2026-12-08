//! Key identifiers: physical key positions and logical keys (PLAT-020).
//!
//! The names follow the W3C UI Events `code` and `key` values, so they read the same on every OS.

#[cfg(feature = "window")]
use winit::keyboard as wk;

/// Declares a platform-neutral enum whose variants have the same names as the `winit` enum they
/// mirror, plus the total mapping from the `winit` enum (unknown future variants map to `None`).
macro_rules! mirror_enum {
    (
        $(#[$meta:meta])*
        $name:ident from $winit:path, fn $map:ident { $($variant:ident),* $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[non_exhaustive]
        pub enum $name {
            $(
                #[allow(missing_docs)]
                $variant,
            )*
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The W3C name of this value (for configuration files and logs).
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$variant => stringify!($variant),)*
                }
            }

            /// Parses a W3C name as returned by [`Self::name`]. Unknown names give `None`.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($variant) => Some($name::$variant),)*
                    _ => None,
                }
            }
        }

        /// Maps the `winit` value to the platform-neutral one. Values this version does not know
        /// map to `None`.
        #[allow(unreachable_patterns)]
        #[cfg(feature = "window")]
        pub(crate) fn $map(value: $winit) -> Option<$name> {
            use $winit as W;
            match value {
                $(W::$variant => Some($name::$variant),)*
                _ => None,
            }
        }
    };
}

mirror_enum! {
    /// A physical key position, independent of the keyboard layout (PLAT-020). `KeyA` is the key
    /// in the position of "A" on a US keyboard, whatever the layout prints on it.
    KeyCode from wk::KeyCode, fn map_key_code {
        Backquote, Backslash, BracketLeft, BracketRight, Comma, Digit0, Digit1, Digit2, Digit3,
        Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Equal, IntlBackslash, IntlRo, IntlYen,
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ, Minus, Period, Quote,
        Semicolon, Slash, AltLeft, AltRight, Backspace, CapsLock, ContextMenu, ControlLeft,
        ControlRight, Enter, SuperLeft, SuperRight, ShiftLeft, ShiftRight, Space, Tab, Convert,
        KanaMode, Lang1, Lang2, Lang3, Lang4, Lang5, NonConvert, Delete, End, Help, Home, Insert,
        PageDown, PageUp, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, NumLock, Numpad0, Numpad1,
        Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9, NumpadAdd,
        NumpadBackspace, NumpadClear, NumpadClearEntry, NumpadComma, NumpadDecimal, NumpadDivide,
        NumpadEnter, NumpadEqual, NumpadHash, NumpadMemoryAdd, NumpadMemoryClear,
        NumpadMemoryRecall, NumpadMemoryStore, NumpadMemorySubtract, NumpadMultiply,
        NumpadParenLeft, NumpadParenRight, NumpadStar, NumpadSubtract, Escape, Fn, FnLock,
        PrintScreen, ScrollLock, Pause, BrowserBack, BrowserFavorites, BrowserForward, BrowserHome,
        BrowserRefresh, BrowserSearch, BrowserStop, Eject, LaunchApp1, LaunchApp2, LaunchMail,
        MediaPlayPause, MediaSelect, MediaStop, MediaTrackNext, MediaTrackPrevious, Power, Sleep,
        AudioVolumeDown, AudioVolumeMute, AudioVolumeUp, WakeUp, Meta, Hyper, Turbo, Abort, Resume,
        Suspend, Again, Copy, Cut, Find, Open, Paste, Props, Select, Undo, Hiragana, Katakana, F1,
        F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20, F21,
        F22, F23, F24, F25, F26, F27, F28, F29, F30, F31, F32, F33, F34, F35,
    }
}

mirror_enum! {
    /// A named logical key: what the key means under the current layout, for keys that do not
    /// produce a character. Rare media and TV keys are reported as [`LogicalKey::Unidentified`].
    NamedKey from wk::NamedKey, fn map_named_key {
        Alt, AltGraph, CapsLock, Control, Fn, FnLock, NumLock, ScrollLock, Shift, Symbol,
        SymbolLock, Meta, Hyper, Super, Enter, Tab, Space, ArrowDown, ArrowLeft, ArrowRight,
        ArrowUp, End, Home, PageDown, PageUp, Backspace, Clear, Copy, CrSel, Cut, Delete, EraseEof,
        ExSel, Insert, Paste, Redo, Undo, Accept, Again, Attn, Cancel, ContextMenu, Escape,
        Execute, Find, Help, Pause, Play, Props, Select, ZoomIn, ZoomOut, PrintScreen,
        AllCandidates, Alphanumeric, CodeInput, Compose, Convert, FinalMode, GroupFirst, GroupLast,
        GroupNext, GroupPrevious, ModeChange, NextCandidate, NonConvert, PreviousCandidate,
        Process, SingleCandidate, HangulMode, HanjaMode, JunjaMode, Eisu, Hankaku, Hiragana,
        HiraganaKatakana, KanaMode, KanjiMode, Katakana, Romaji, Zenkaku, ZenkakuHankaku,
        MediaPlayPause, MediaStop, MediaTrackNext, MediaTrackPrevious, AudioVolumeDown,
        AudioVolumeUp, AudioVolumeMute, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13,
        F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24, F25, F26, F27, F28, F29, F30, F31,
        F32, F33, F34, F35,
    }
}

/// The physical key of a key event (PLAT-020): a known position, or the OS scan code when the
/// position has no name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PhysicalKey {
    /// A key with a known position.
    Code(KeyCode),
    /// A key without a known position; holds the OS scan code when the OS gives one.
    Unidentified(Option<u32>),
}

/// The logical key of a key event: what the key means under the current layout and modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LogicalKey {
    /// A named key such as `Enter` or `ArrowLeft`.
    Named(NamedKey),
    /// The character(s) the key stands for under the current layout, e.g. "z" on a German layout
    /// for the key in the US "Y" position. Use the text stream, not this, to type text.
    Character(String),
    /// A dead key; holds the accent character when the OS reports it.
    Dead(Option<char>),
    /// The OS reported a key this layer cannot name.
    Unidentified,
}

/// Where a key sits on the keyboard, for keys that exist more than once (Shift, numpad digits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum KeyLocation {
    /// The only key of its kind, or the main one.
    #[default]
    Standard,
    /// The left-hand key.
    Left,
    /// The right-hand key.
    Right,
    /// The numeric keypad key.
    Numpad,
}

/// Translates a `winit` physical key (pure function).
#[cfg(feature = "window")]
pub fn map_physical_key(key: wk::PhysicalKey) -> PhysicalKey {
    match key {
        wk::PhysicalKey::Code(code) => match map_key_code(code) {
            Some(code) => PhysicalKey::Code(code),
            None => PhysicalKey::Unidentified(None),
        },
        wk::PhysicalKey::Unidentified(native) => PhysicalKey::Unidentified(native_code(native)),
    }
}

#[cfg(feature = "window")]
fn native_code(native: wk::NativeKeyCode) -> Option<u32> {
    match native {
        wk::NativeKeyCode::Unidentified => None,
        wk::NativeKeyCode::Android(c) | wk::NativeKeyCode::Xkb(c) => Some(c),
        wk::NativeKeyCode::MacOS(c) | wk::NativeKeyCode::Windows(c) => Some(u32::from(c)),
    }
}

/// Translates a `winit` logical key (pure function).
#[cfg(feature = "window")]
pub fn map_logical_key(key: &wk::Key) -> LogicalKey {
    match key {
        wk::Key::Named(named) => match map_named_key(*named) {
            Some(named) => LogicalKey::Named(named),
            None => LogicalKey::Unidentified,
        },
        wk::Key::Character(text) => LogicalKey::Character(text.to_string()),
        wk::Key::Dead(c) => LogicalKey::Dead(*c),
        wk::Key::Unidentified(_) => LogicalKey::Unidentified,
    }
}

/// Translates a `winit` key location (pure function).
#[cfg(feature = "window")]
pub fn map_key_location(location: wk::KeyLocation) -> KeyLocation {
    match location {
        wk::KeyLocation::Standard => KeyLocation::Standard,
        wk::KeyLocation::Left => KeyLocation::Left,
        wk::KeyLocation::Right => KeyLocation::Right,
        wk::KeyLocation::Numpad => KeyLocation::Numpad,
    }
}
