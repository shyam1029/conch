import Testing

// KeyComposition.swift is compiled into this test bundle.

@Suite("Keys and input methods")
struct KeyCompositionTests {
    @Test func plainKeysAreSentWithTheirText() {
        #expect(
            KeyComposition.actions(
                wasComposing: false, stillComposing: false, inserted: ["a"], commandRequested: false,
                keyText: "a") == [.key(text: "a")])
        // Not text (Return, arrows): the key itself.
        #expect(
            KeyComposition.actions(
                wasComposing: false, stillComposing: false, inserted: [], commandRequested: true,
                keyText: "\r") == [.key(text: "\r")])
    }

    @Test func returnConfirmingJapaneseInputSendsOnlyTheText() {
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: false, inserted: ["日本"], commandRequested: false,
                keyText: "\r") == [.commit("日本")])
    }

    @Test func returnAfterAKoreanSyllableSendsTheSyllableAndReturn() {
        // The Korean input method commits "한" and passes Return on (insertNewline:).
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: false, inserted: ["한"], commandRequested: true,
                keyText: "\r") == [.commit("한"), .key(text: "\r")])
    }

    @Test func keysTheInputMethodKeepsAreNotSent() {
        // Composing goes on (a jamo added or removed): nothing for the terminal.
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: true, inserted: [], commandRequested: false,
                keyText: "k") == [])
        // The last jamo removed, no text committed: not a Backspace for the shell.
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: false, inserted: [], commandRequested: true,
                keyText: "\u{7f}") == [])
    }

    @Test func moreInputMethodCases() {
        // Korean Space: the syllable and the space both come as text.
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: false, inserted: ["한", " "], commandRequested: false,
                keyText: " ") == [.commit("한"), .commit(" ")])
        // A jamo that starts the next syllable commits the last one: only the commit.
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: true, inserted: ["한"], commandRequested: false,
                keyText: "g") == [.commit("한")])
        // Escape that commits and passes Escape on: the text, then Escape.
        #expect(
            KeyComposition.actions(
                wasComposing: true, stillComposing: false, inserted: ["한"], commandRequested: true,
                keyText: "\u{1b}") == [.commit("한"), .key(text: "\u{1b}")])
    }
}
