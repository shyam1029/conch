/// The keys bound in the config (and by its presets and defaults), and which of them a key press
/// is. The config's layers are resolved in Rust (`conch-config`); this matches key events against
/// the result. Pure, so it's testable without a window.

/// ⌘, ⌃, ⌥ and ⇧, as the bits Rust uses (`conch_config::keys`). Other flags don't count.
struct KeyModifiers: OptionSet, Equatable {
    let rawValue: UInt8

    static let command = KeyModifiers(rawValue: 1)
    static let control = KeyModifiers(rawValue: 2)
    static let option = KeyModifiers(rawValue: 4)
    static let shift = KeyModifiers(rawValue: 8)
}

/// A bound key.
struct KeyBinding: Equatable {
    enum Effect: Equatable {
        /// An action's name, such as `new-tab`.
        case action(String)
        /// Characters sent to the program.
        case text(String)
    }

    let modifiers: KeyModifiers
    /// A named key's virtual key code; `nil` for a key that's matched by its character.
    let keyCode: UInt16?
    /// The character, in lower case ("" for a named key).
    let character: String
    let effect: Effect

    /// What a menu item shows for this key (AppKit's characters for named keys); `nil` if a
    /// menu can't show it.
    var menuKey: Character? {
        guard let keyCode else { return character.first }
        return Self.menuKeys[keyCode]
    }

    private static let menuKeys: [UInt16: Character] = [
        36: "\r", 48: "\t", 49: " ", 53: "\u{1b}", 51: "\u{8}", 117: "\u{F728}",
        126: "\u{F700}", 125: "\u{F701}", 123: "\u{F702}", 124: "\u{F703}",
        115: "\u{F729}", 119: "\u{F72B}", 116: "\u{F72C}", 121: "\u{F72D}",
        // F1 to F20.
        122: "\u{F704}", 120: "\u{F705}", 99: "\u{F706}", 118: "\u{F707}", 96: "\u{F708}",
        97: "\u{F709}", 98: "\u{F70A}", 100: "\u{F70B}", 101: "\u{F70C}", 109: "\u{F70D}",
        103: "\u{F70E}", 111: "\u{F70F}", 105: "\u{F710}", 107: "\u{F711}", 113: "\u{F712}",
        106: "\u{F713}", 64: "\u{F714}", 79: "\u{F715}", 80: "\u{F716}", 90: "\u{F717}",
    ]
}

/// A key being pressed.
struct KeyPress {
    let modifiers: KeyModifiers
    let keyCode: UInt16
    /// What the key types without modifiers (with ⌘ held, what the layout gives for ⌘).
    let character: String
    /// What it types with Shift.
    let shifted: String
}

/// What a key press means.
enum KeyResolution: Equatable {
    /// Nothing is bound to it.
    case unbound
    /// Something is, but right now the key is the program's (or the input method's).
    case program
    case apply(KeyBinding)
}

/// The keys in effect for a terminal.
struct KeyTable {
    /// Each key once, an action's preferred one first.
    let bindings: [KeyBinding]

    init(_ bindings: [KeyBinding]) {
        self.bindings = bindings
    }

    /// Actions that act on what the terminal shows, so a full-screen program may want the key.
    private static let terminalActions: Set<String> = scrollActions.union([
        "previous-command", "next-command", "select-output",
    ])

    /// Actions that move through the history, which the alternate screen doesn't have.
    private static let scrollActions: Set<String> = [
        "scroll-line-up", "scroll-line-down", "scroll-page-up", "scroll-page-down",
        "scroll-to-top", "scroll-to-bottom",
    ]

    /// The digit row's key codes (kVK_ANSI_0 to kVK_ANSI_9) and their digits.
    private static let digitRowKeys: [UInt16: String] = [
        18: "1", 19: "2", 20: "3", 21: "4", 23: "5", 22: "6", 26: "7", 28: "8", 25: "9", 29: "0",
    ]

    /// The binding for a key press.
    func binding(for press: KeyPress) -> KeyBinding? {
        // By position first, so the digit row works on layouts where it types other characters
        // (AZERTY).
        if let digit = Self.digitRowKeys[press.keyCode],
            let found = first(press.modifiers, character: digit)
        {
            return found
        }
        if let found = bindings.first(where: {
            $0.keyCode == press.keyCode && $0.modifiers == press.modifiers
        }) {
            return found
        }
        // Tabs are picked by the digit row only (not the keypad).
        if let found = first(press.modifiers, character: press.character.lowercased()),
            !Self.picksTab(found)
        {
            return found
        }
        // A key that types "+" with Shift is ⌘+, as menus have it.
        if press.modifiers.contains(.shift), press.shifted == "+" {
            return first(press.modifiers.subtracting(.shift), character: "+")
        }
        return nil
    }

    /// What to do with a key press. `kittyKeyboard`: the program uses the kitty keyboard
    /// protocol; unless the shell is `atPrompt` (fish turns it on there), such a program gets
    /// keys that send text or act on the terminal, and every key without ⌘. While the input
    /// method is `composing`, only ⌘ actions apply: nothing is sent into the middle of it. On
    /// the `alternateScreen` there's no history, so scrolling keys are the program's.
    func resolve(
        _ press: KeyPress, kittyKeyboard: Bool, atPrompt: Bool, composing: Bool,
        alternateScreen: Bool = false
    ) -> KeyResolution {
        guard let found = binding(for: press) else { return .unbound }
        if alternateScreen, case .action(let name) = found.effect,
            Self.scrollActions.contains(name)
        {
            return .program
        }
        let command = press.modifiers.contains(.command)
        if composing {
            if case .action = found.effect, command {
                return .apply(found)
            }
            return .program
        }
        if kittyKeyboard && !atPrompt {
            switch found.effect {
            case .text: return .program
            case .action(let name) where !command || Self.terminalActions.contains(name):
                return .program
            case .action: break
            }
        }
        return .apply(found)
    }

    /// The key a menu shows for `action`; `nil` if it has none.
    func shortcut(for action: String) -> KeyBinding? {
        bindings.first { $0.effect == .action(action) }
    }

    /// What `use-selection-for-find` searches for: the selection's first line, up to about 1 KB
    /// (a find field holds one line, and Select All can be megabytes).
    static func findText(from selection: String) -> String {
        var text = ""
        var bytes = 0
        for character in selection.prefix(while: { !$0.isNewline }) {
            bytes += character.utf8.count
            if bytes > 1024 { break }
            text.append(character)
        }
        return text
    }

    /// The position of the tab a `select-tab-N` or `select-last-tab` action picks among `tabs`
    /// tabs (which may be past the last); `nil` for other actions.
    static func tabIndex(of action: String, tabs: Int) -> Int? {
        if action == "select-last-tab" {
            return tabs - 1
        }
        guard action.hasPrefix("select-tab-"), let number = Int(action.dropFirst(11)) else {
            return nil
        }
        return number - 1
    }

    private static func picksTab(_ binding: KeyBinding) -> Bool {
        guard case .action(let name) = binding.effect else { return false }
        return tabIndex(of: name, tabs: 1) != nil
    }

    private func first(_ modifiers: KeyModifiers, character: String) -> KeyBinding? {
        guard !character.isEmpty else { return nil }
        return bindings.first { $0.character == character && $0.modifiers == modifiers }
    }
}
