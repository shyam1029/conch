import Testing

// KeyBindings.swift is compiled into this test bundle.

@Suite("Key bindings")
struct KeyBindingsTests {
    private static func key(
        _ modifiers: KeyModifiers, _ character: String, _ effect: KeyBinding.Effect
    ) -> KeyBinding {
        KeyBinding(modifiers: modifiers, keyCode: nil, character: character, effect: effect)
    }

    private static func named(
        _ modifiers: KeyModifiers, _ keyCode: UInt16, _ effect: KeyBinding.Effect
    ) -> KeyBinding {
        KeyBinding(modifiers: modifiers, keyCode: keyCode, character: "", effect: effect)
    }

    private let table = KeyTable([
        key(.command, "t", .action("new-tab")),
        key(.command, "+", .action("font-bigger")),
        key(.command, "=", .action("font-bigger")),
        key(.command, "-", .action("font-smaller")),
        key(.command, "1", .action("select-tab-1")),
        key(.command, "9", .action("select-last-tab")),
        key(.command, "0", .action("font-reset")),
        key([.command, .shift], "a", .action("select-output")),
        named(.option, 123, .text("\u{1b}b")),
        named(.command, 126, .action("previous-command")),
        named(.command, 125, .action("next-command")),
        key(.control, "k", .action("copy-output")),
    ])

    private func press(
        _ modifiers: KeyModifiers, _ character: String = "", code: UInt16 = 200, shifted: String = ""
    ) -> KeyPress {
        KeyPress(modifiers: modifiers, keyCode: code, character: character, shifted: shifted)
    }

    private func effect(_ press: KeyPress) -> KeyBinding.Effect? {
        table.binding(for: press)?.effect
    }

    @Test func printableKeysMatchByCharacterAndExactModifiers() {
        #expect(effect(press(.command, "t")) == .action("new-tab"))
        #expect(effect(press(.command, "T")) == .action("new-tab"), "case doesn't matter")
        #expect(effect(press([.command, .shift], "a")) == .action("select-output"))
        #expect(effect(press([.command, .shift], "t")) == nil)
        #expect(effect(press([.command, .option], "t")) == nil)
        #expect(effect(press([], "t")) == nil)
        #expect(effect(press(.command, "")) == nil, "a key that types nothing")
    }

    @Test func namedKeysMatchByKeyCode() {
        #expect(effect(press(.option, "\u{F702}", code: 123)) == .text("\u{1b}b"))
        #expect(effect(press(.command, code: 126)) == .action("previous-command"))
        #expect(effect(press(.command, code: 123)) == nil)
    }

    @Test func digitsMatchByPositionSoAzertyKeepsItsTabKeys() {
        // AZERTY: the 1 key types "&", the 9 key "ç", the 0 key "à".
        #expect(effect(press(.command, "&", code: 18)) == .action("select-tab-1"))
        #expect(effect(press(.command, "ç", code: 25)) == .action("select-last-tab"))
        #expect(effect(press(.command, "à", code: 29)) == .action("font-reset"))
        // Only the digit row picks tabs, not the keypad's digits.
        #expect(effect(press(.command, "1", code: 83)) == nil)
        #expect(effect(press(.command, "0", code: 82)) == .action("font-reset"))
    }

    @Test func aKeyThatTypesPlusWithShiftIsCommandPlus() {
        // Swiss German: ⇧1 types "+".
        let swiss = press([.command, .shift], "j", code: 200, shifted: "+")
        #expect(effect(swiss) == .action("font-bigger"))
        #expect(effect(press([.command, .shift], "j", shifted: "J")) == nil)
    }

    private func resolved(
        _ press: KeyPress, kitty: Bool = false, atPrompt: Bool = false, composing: Bool = false
    ) -> KeyResolution {
        table.resolve(press, kittyKeyboard: kitty, atPrompt: atPrompt, composing: composing)
    }

    private func applies(_ resolution: KeyResolution) -> Bool {
        if case .apply = resolution { true } else { false }
    }

    @Test func aKittyProgramGetsTextKeysAndTerminalActions() {
        let word = press(.option, code: 123)
        for press in [word, press(.command, code: 126), press(.command, code: 125)] {
            #expect(resolved(press, kitty: true) == .program)
            #expect(applies(resolved(press, kitty: true, atPrompt: true)), "the shell's prompt")
            #expect(applies(resolved(press)))
        }
        #expect(resolved(press([.command, .shift], "a"), kitty: true) == .program)
        // App actions with ⌘ always go to the app; without it they're the program's too.
        #expect(applies(resolved(press(.command, "t"), kitty: true)))
        #expect(resolved(press(.control, "k"), kitty: true) == .program)
        #expect(applies(resolved(press(.control, "k"), kitty: true, atPrompt: true)))
        #expect(applies(resolved(press(.control, "k"))))
    }

    @Test func scrollingKeysAreTheProgramsOnTheAlternateScreen() {
        for action in [
            "scroll-line-up", "scroll-line-down", "scroll-page-up", "scroll-page-down",
            "scroll-to-top", "scroll-to-bottom",
        ] {
            let table = KeyTable([Self.named(.shift, 116, .action(action))])
            let page = press(.shift, code: 116)
            func resolved(kitty: Bool, alternate: Bool) -> KeyResolution {
                table.resolve(
                    page, kittyKeyboard: kitty, atPrompt: false, composing: false,
                    alternateScreen: alternate)
            }
            #expect(applies(resolved(kitty: false, alternate: false)), "\(action)")
            #expect(resolved(kitty: false, alternate: true) == .program, "no history: \(action)")
            #expect(resolved(kitty: true, alternate: false) == .program, "like ⌘↑: \(action)")
        }
        // Other actions still apply on the alternate screen.
        #expect(
            applies(
                table.resolve(
                    press(.command, "t"), kittyKeyboard: false, atPrompt: false, composing: false,
                    alternateScreen: true)))
    }

    @Test func aKittyProgramGetsCommandScrollingKeys() {
        let table = KeyTable([Self.named(.command, 115, .action("scroll-to-top"))])
        let home = press(.command, code: 115)
        #expect(
            table.resolve(home, kittyKeyboard: true, atPrompt: false, composing: false)
                == .program)
        #expect(
            applies(table.resolve(home, kittyKeyboard: true, atPrompt: true, composing: false)))
    }

    @Test func theSelectionsFirstLineIsWhatIsSearchedFor() {
        #expect(KeyTable.findText(from: "error: no") == "error: no")
        #expect(KeyTable.findText(from: "first\nsecond") == "first")
        #expect(KeyTable.findText(from: "first\r\nsecond") == "first")
        #expect(KeyTable.findText(from: "\nsecond") == "")
        #expect(KeyTable.findText(from: String(repeating: "a", count: 5000)).utf8.count == 1024)
        // Never half a character.
        #expect(KeyTable.findText(from: String(repeating: "é", count: 600)).count == 512)
        #expect(KeyTable.findText(from: "x" + String(repeating: "é", count: 600)).utf8.count == 1023)
    }

    @Test func whileComposingOnlyCommandBindingsApply() {
        #expect(resolved(press(.option, code: 123), composing: true) == .program)
        #expect(resolved(press(.control, "k"), composing: true) == .program)
        #expect(applies(resolved(press(.command, "t"), composing: true)))
        #expect(applies(resolved(press(.command, code: 126), composing: true)))
    }

    @Test func whileComposingCommandTextKeysDontFire() {
        let table = KeyTable([Self.named(.command, 51, .text("\u{15}"))])
        let delete = press(.command, code: 51)
        #expect(
            table.resolve(delete, kittyKeyboard: false, atPrompt: true, composing: true)
                == .program)
        #expect(
            applies(
                table.resolve(delete, kittyKeyboard: false, atPrompt: true, composing: false)))
    }

    @Test func aReboundCommandPlusAlsoTakesShiftEquals() {
        // A US layout, after `"cmd++" = "split-right"`.
        let rebound = KeyTable([Self.key(.command, "+", .action("split-right"))])
        let shiftEquals = press([.command, .shift], "=", code: 24, shifted: "+")
        #expect(rebound.binding(for: shiftEquals)?.effect == .action("split-right"))
        #expect(KeyTable([]).binding(for: shiftEquals) == nil)
    }

    @Test func anUnboundKeyIsUnbound() {
        #expect(resolved(press(.option, "x"), kitty: true, composing: true) == .unbound)
    }

    @Test func tabActionsPickATab() {
        #expect(KeyTable.tabIndex(of: "select-tab-1", tabs: 3) == 0)
        #expect(KeyTable.tabIndex(of: "select-tab-3", tabs: 3) == 2)
        #expect(KeyTable.tabIndex(of: "select-tab-4", tabs: 3) == 3, "past the end: no such tab")
        #expect(KeyTable.tabIndex(of: "select-last-tab", tabs: 3) == 2)
        #expect(KeyTable.tabIndex(of: "new-tab", tabs: 3) == nil)
    }

    @Test func menusShowAnActionsFirstKey() {
        #expect(table.shortcut(for: "font-bigger")?.character == "+")
        #expect(table.shortcut(for: "new-tab")?.menuKey == "t")
        #expect(table.shortcut(for: "previous-command")?.menuKey == "\u{F700}")
        #expect(table.shortcut(for: "zoom-pane") == nil, "unbound: no shortcut")
        let keys: [(UInt16, Character)] = [
            (36, "\r"), (48, "\t"), (49, " "), (53, "\u{1b}"), (51, "\u{8}"), (117, "\u{F728}"),
            (123, "\u{F702}"), (124, "\u{F703}"), (125, "\u{F701}"), (115, "\u{F729}"),
            (119, "\u{F72B}"), (116, "\u{F72C}"), (121, "\u{F72D}"), (122, "\u{F704}"),
            (90, "\u{F717}"),
        ]
        for (code, character) in keys {
            #expect(Self.named([], code, .action("x")).menuKey == character, "key code \(code)")
        }
    }
}
