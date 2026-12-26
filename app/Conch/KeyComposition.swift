/// What a key the input method saw becomes, for the terminal. Pure, so it's testable without an
/// input method.
enum KeyComposition {
    enum Action: Equatable {
        /// Text an input method committed: sent as text, not as a key.
        case commit(String)
        /// The key itself, with the text it produced (empty for keys that aren't text).
        case key(text: String)
    }

    /// For one key-down: `wasComposing` and `stillComposing`, whether a composition was in
    /// progress before and after the input method handled the key; `inserted`, the text it
    /// inserted; `commandRequested`, whether it also passed the key on as a command (Return as
    /// `insertNewline:`, an arrow as `moveLeft:`…); `keyText`, the key's own characters.
    static func actions(
        wasComposing: Bool, stillComposing: Bool, inserted: [String], commandRequested: Bool,
        keyText: String
    ) -> [Action] {
        if inserted.isEmpty {
            // Not text (arrows, Return, Ctrl+C…), unless the input method used the key for its
            // composition (even one it ended without text: that's no key for the shell).
            return wasComposing || stillComposing ? [] : [.key(text: keyText)]
        }
        guard wasComposing else {
            return inserted.map { .key(text: $0) }
        }
        // A composition was committed: its text, not the key that committed it (Return
        // confirming Japanese input mustn't also send Return)...
        var actions = inserted.map(Action.commit)
        // ...unless the input method passed the key on too: Korean input commits the syllable
        // and Return is still Return (an arrow still moves).
        if commandRequested && !stillComposing {
            actions.append(.key(text: keyText))
        }
        return actions
    }
}
