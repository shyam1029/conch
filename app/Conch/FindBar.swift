import AppKit

/// The find bar, floating at the top right of a pane: typing finds as you go (ASCII letters in
/// any case), Enter / ⇧Enter or the arrows move to the next (older) / previous (newer) match, Esc
/// or Done closes it. Shows "k of n" while there are matches.
@MainActor
final class FindBar: NSView, NSSearchFieldDelegate {
    private weak var terminal: TerminalView?
    private let field = FindField()
    private let status = NSTextField(labelWithString: "")
    private var pollTimer: Timer?
    /// The `.*` button.
    private var regexButton = NSButton()

    /// Whether the bars search with regular expressions: every pane's, until Conch quits.
    static var regex = false
    private static let regexChanged = Notification.Name("ConchFindRegexChanged")
    /// Called when the bar closes (Esc, Done).
    var onClose: (() -> Void)?

    init(terminal: TerminalView) {
        self.terminal = terminal
        super.init(frame: NSRect(x: 0, y: 0, width: 360, height: 34))
        wantsLayer = true
        layer?.cornerRadius = 8
        layer?.borderWidth = 1

        field.placeholderString = "Find"
        field.setAccessibilityLabel("Find")
        field.delegate = self
        field.sendsSearchStringImmediately = true
        // Clicking into the field makes its pane the focused one.
        field.onFocus = { [weak self] in self?.terminal?.onFocus?() }
        field.stringValue = terminal.lastFindText
        status.textColor = .secondaryLabelColor
        status.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        // In a narrow pane the status gives way before the field does.
        status.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        let previous = Self.button(symbol: "chevron.up", label: "Previous Match", action: #selector(previousMatch(_:)), target: self)
        let next = Self.button(symbol: "chevron.down", label: "Next Match", action: #selector(nextMatch(_:)), target: self)
        let done = NSButton(title: "Done", target: self, action: #selector(close(_:)))
        done.bezelStyle = .rounded
        done.controlSize = .small

        regexButton = NSButton(title: ".*", target: self, action: #selector(toggleRegex(_:)))
        regexButton.setButtonType(.pushOnPushOff)
        regexButton.bezelStyle = .texturedRounded
        regexButton.controlSize = .small
        regexButton.toolTip = "Regular expression (\u{2325}\u{2318}R)"
        regexButton.setAccessibilityLabel("Regular Expression")
        regexButton.state = Self.regex ? .on : .off
        NotificationCenter.default.addObserver(
            self, selector: #selector(regexDidChange(_:)), name: Self.regexChanged, object: nil)

        let stack = NSStackView(views: [field, regexButton, status, previous, next, done])
        stack.orientation = .horizontal
        stack.spacing = 6
        // In a narrow pane the status goes first, then the field shrinks.
        stack.setClippingResistancePriority(.defaultLow, for: .horizontal)
        stack.setVisibilityPriority(.detachOnlyIfNecessary, for: status)
        stack.edgeInsets = NSEdgeInsets(top: 5, left: 8, bottom: 5, right: 8)
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            {
                let minimum = field.widthAnchor.constraint(greaterThanOrEqualToConstant: 120)
                minimum.priority = .defaultHigh
                return minimum
            }(),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("the find bar is made in code")
    }

    private static func button(
        symbol: String, label: String, action: Selector, target: AnyObject
    ) -> NSButton {
        let image = NSImage(systemSymbolName: symbol, accessibilityDescription: label) ?? NSImage()
        let button = NSButton(image: image, target: target, action: action)
        button.bezelStyle = .texturedRounded
        button.controlSize = .small
        button.toolTip = label
        return button
    }

    /// ⌘↑ / ⌘↓ move the cursor in the field: the Edit menu's command items would otherwise
    /// take them, even while disabled.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // ⌥⌘R in the field: the `.*` button. The character is the one the layout gives with ⌘.
        if let editor = field.currentEditor(), window?.firstResponder === editor,
            event.modifierFlags.intersection([.command, .shift, .option, .control])
                == [.command, .option],
            event.characters(byApplyingModifiers: .command)?.lowercased() == "r"
        {
            toggleRegex(nil)
            return true
        }
        if let editor = field.currentEditor(), window?.firstResponder === editor,
            event.modifierFlags.intersection([.command, .shift, .option, .control]) == .command,
            event.keyCode == 126 || event.keyCode == 125
        {
            editor.keyDown(with: event)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    override var wantsUpdateLayer: Bool { true }

    /// The background and border follow the appearance (light / dark).
    override func updateLayer() {
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        layer?.borderColor = NSColor.separatorColor.cgColor
    }

    /// Puts the cursor in the field (selecting its text) and starts showing the progress. Text
    /// left from the last search (or set from the selection) is searched again.
    func focus() {
        field.stringValue = terminal?.lastFindText ?? ""
        window?.makeFirstResponder(field)
        field.currentEditor()?.selectAll(nil)
        if !field.stringValue.isEmpty {
            terminal?.find(field.stringValue)
        }
        startPolling()
        updateStatus()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil {
            pollTimer?.invalidate()
            pollTimer = nil
        }
    }

    private func startPolling() {
        guard pollTimer == nil else { return }
        let timer = Timer(timeInterval: 0.1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.updateStatus() }
        }
        timer.tolerance = 0.05
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    private func updateStatus() {
        guard let terminal else { return }
        let (total, selected, searching, problem) = terminal.searchStatus()
        if field.stringValue.isEmpty {
            status.stringValue = ""
        } else if let problem {
            status.stringValue = problem
        } else if total == 0 {
            status.stringValue = searching ? "Searching…" : "No matches"
        } else if let selected {
            status.stringValue = "\(selected + 1) of \(total)"
        } else {
            status.stringValue = searching ? "\(total)…" : "\(total) found"
        }
    }

    // MARK: - Actions

    func controlTextDidChange(_ notification: Notification) {
        terminal?.lastFindText = field.stringValue
        // The status follows on the next poll, once the search has caught up.
        terminal?.find(field.stringValue)
    }

    @objc func toggleRegex(_ sender: Any?) {
        Self.setRegex(!Self.regex)
    }

    /// Changes the mode of every bar.
    static func setRegex(_ regex: Bool) {
        guard regex != Self.regex else { return }
        Self.regex = regex
        NotificationCenter.default.post(name: regexChanged, object: nil)
    }

    /// Every open bar shows the new mode and searches again.
    @objc private func regexDidChange(_ notification: Notification) {
        regexButton.state = Self.regex ? .on : .off
        if !field.stringValue.isEmpty {
            terminal?.find(field.stringValue)
        }
        updateStatus()
    }

    @objc func nextMatch(_ sender: Any?) {
        terminal?.findNext()
        updateStatus()
    }

    @objc func previousMatch(_ sender: Any?) {
        terminal?.findPrevious()
        updateStatus()
    }

    @objc func close(_ sender: Any?) {
        pollTimer?.invalidate()
        pollTimer = nil
        terminal?.endFind()
        onClose?()
    }

    /// Return in the field: the next match (⇧Return: the previous one); Esc closes the bar.
    /// (Handled here, not as the field's action, which fires on every change.)
    func control(
        _ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector
    ) -> Bool {
        switch commandSelector {
        case #selector(insertNewline(_:)):
            if NSApp.currentEvent?.modifierFlags.contains(.shift) == true {
                previousMatch(nil)
            } else {
                nextMatch(nil)
            }
        case #selector(cancelOperation(_:)):
            close(nil)
        default:
            return false
        }
        return true
    }
}

/// The find bar's search field: says when it gets keyboard focus.
@MainActor
private final class FindField: NSSearchField {
    var onFocus: (() -> Void)?

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted {
            onFocus?()
        }
        return accepted
    }
}
