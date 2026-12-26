import AppKit

/// The find bar, floating at the top right of a pane: typing finds as you go (ASCII letters in
/// any case), Enter / ⇧Enter or the arrows move to the next (older) / previous (newer) match, Esc
/// or Done closes it. Shows "k of n" while there are matches.
@MainActor
final class FindBar: NSView, NSSearchFieldDelegate {
    private weak var terminal: TerminalView?
    private let field = NSSearchField()
    private let status = NSTextField(labelWithString: "")
    private var pollTimer: Timer?
    /// Called when the bar closes (Esc, Done).
    var onClose: (() -> Void)?

    init(terminal: TerminalView) {
        self.terminal = terminal
        super.init(frame: NSRect(x: 0, y: 0, width: 360, height: 34))
        wantsLayer = true
        layer?.cornerRadius = 8
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
        layer?.borderColor = NSColor.separatorColor.cgColor
        layer?.borderWidth = 1

        field.placeholderString = "Find"
        field.delegate = self
        field.sendsSearchStringImmediately = true
        field.target = self
        field.action = #selector(fieldAction(_:))
        status.textColor = .secondaryLabelColor
        status.font = .monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
        status.setContentCompressionResistancePriority(.required, for: .horizontal)

        let previous = Self.button(symbol: "chevron.up", label: "Previous Match", action: #selector(previousMatch(_:)), target: self)
        let next = Self.button(symbol: "chevron.down", label: "Next Match", action: #selector(nextMatch(_:)), target: self)
        let done = NSButton(title: "Done", target: self, action: #selector(close(_:)))
        done.bezelStyle = .rounded
        done.controlSize = .small

        let stack = NSStackView(views: [field, status, previous, next, done])
        stack.orientation = .horizontal
        stack.spacing = 6
        stack.edgeInsets = NSEdgeInsets(top: 5, left: 8, bottom: 5, right: 8)
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor),
            stack.topAnchor.constraint(equalTo: topAnchor),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            field.widthAnchor.constraint(greaterThanOrEqualToConstant: 160),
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

    /// Puts the cursor in the field (selecting its text) and starts showing the progress.
    func focus() {
        window?.makeFirstResponder(field)
        field.currentEditor()?.selectAll(nil)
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
        RunLoop.main.add(timer, forMode: .common)
        pollTimer = timer
    }

    private func updateStatus() {
        guard let terminal else { return }
        let (total, selected, searching) = terminal.searchStatus()
        if field.stringValue.isEmpty {
            status.stringValue = ""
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
        terminal?.find(field.stringValue)
        updateStatus()
    }

    /// Enter in the field: the next match (⇧Enter: the previous one).
    @objc private func fieldAction(_ sender: Any?) {
        guard NSApp.currentEvent?.type == .keyDown else { return }
        if NSApp.currentEvent?.modifierFlags.contains(.shift) == true {
            previousMatch(sender)
        } else {
            nextMatch(sender)
        }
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

    /// Esc in the field closes the bar.
    func control(
        _ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector
    ) -> Bool {
        if commandSelector == #selector(cancelOperation(_:)) {
            close(nil)
            return true
        }
        return false
    }
}
