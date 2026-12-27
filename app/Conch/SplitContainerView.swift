import AppKit

/// A tab's content: its terminals laid out by a `SplitTree`, with dividers to drag between
/// them. Every pane is a direct subview, so splitting or closing a pane only moves the others
/// (a terminal's view is never re-parented). One pane can be zoomed to fill the tab; panes
/// without focus are dimmed.
@MainActor
final class SplitContainerView: NSView {
    override var isFlipped: Bool { true }

    private(set) var tree: SplitTree<ObjectIdentifier>?
    private var panes: [ObjectIdentifier: PaneView] = [:]
    private var dividerViews: [DividerView] = []

    /// The pane filling the tab, if one is zoomed.
    private(set) var zoomed: ObjectIdentifier?
    /// The pane with focus (not dimmed).
    var focused: TerminalView? {
        didSet { updateDimming() }
    }
    /// How visible panes without focus are (`unfocused-split-opacity`).
    var unfocusedOpacity: Double = 0.85 {
        didSet { updateDimming() }
    }
    /// Takes each pane's colours and scrollbar from the config again (after a reload).
    func updateDimColors() {
        for pane in panes.values {
            pane.updateDimColor()
            pane.tile()
        }
    }

    /// The terminals, first to last (left to right, top to bottom).
    var terminals: [TerminalView] {
        (tree?.leaves ?? []).compactMap { panes[$0]?.terminal }
    }

    /// The terminals as laid out.
    var terminalLayout: SplitTree<TerminalView>? {
        guard let tree else { return nil }
        return try? tree.mapLeaves { id in
            guard let terminal = panes[id]?.terminal else { throw MissingPane() }
            return terminal
        }
    }

    private struct MissingPane: Error {}

    /// Shows `layout`'s terminals laid out as there (a restored tab), replacing what was shown.
    func setLayout(_ layout: SplitTree<TerminalView>) {
        for terminal in layout.leaves {
            add(terminal)
        }
        zoomed = nil
        tree = layout.mapLeaves { ObjectIdentifier($0) }
        update()
    }

    /// Shows `terminal` as the only pane.
    func setRoot(_ terminal: TerminalView) {
        add(terminal)
        tree = .leaf(ObjectIdentifier(terminal))
        update()
    }

    /// Splits `existing`'s pane along `axis`, `new` taking the right or lower half.
    func split(_ existing: TerminalView, axis: SplitAxis, adding new: TerminalView) {
        guard let tree else { return }
        add(new)
        zoomed = nil
        self.tree = tree.splitting(ObjectIdentifier(existing), axis: axis, adding: ObjectIdentifier(new))
        update()
    }

    /// Takes `terminal`'s pane away; its sibling gets the space. Returns whether panes remain.
    @discardableResult
    func remove(_ terminal: TerminalView) -> Bool {
        let id = ObjectIdentifier(terminal)
        panes.removeValue(forKey: id)?.removeFromSuperview()
        if zoomed == id { zoomed = nil }
        tree = tree?.removing(id)
        update()
        return tree != nil
    }

    /// The terminal next to `terminal` in `direction` as the panes are laid out (even while one
    /// is zoomed), if any.
    func adjacent(to terminal: TerminalView, toward direction: SplitDirection) -> TerminalView? {
        guard let id = tree?.neighbor(of: ObjectIdentifier(terminal), toward: direction, in: bounds)
        else { return nil }
        return panes[id]?.terminal
    }

    /// The terminal next to `terminal` in `direction`, if any (none while a pane is zoomed: only
    /// it is visible).
    func neighbor(of terminal: TerminalView, toward direction: SplitDirection) -> TerminalView? {
        guard zoomed == nil,
            let id = tree?.neighbor(of: ObjectIdentifier(terminal), toward: direction, in: bounds)
        else { return nil }
        return panes[id]?.terminal
    }

    /// The pane `step` places after `terminal`'s, first to last and wrapping around. None while
    /// a pane is zoomed, as with moving by direction.
    func pane(_ step: Int, from terminal: TerminalView) -> TerminalView? {
        guard zoomed == nil, let id = tree?.pane(step, from: ObjectIdentifier(terminal))
        else { return nil }
        return panes[id]?.terminal
    }

    /// Shows (or focuses) the find bar on `terminal`'s pane.
    func showFindBar(for terminal: TerminalView) {
        panes[ObjectIdentifier(terminal)]?.showFindBar()
    }

    /// Whether `terminal`'s pane shows the find bar.
    func hasFindBar(_ terminal: TerminalView) -> Bool {
        panes[ObjectIdentifier(terminal)]?.findBar != nil
    }

    /// Zooms `terminal`'s pane to fill the tab, or back if it's zoomed. A single pane doesn't
    /// zoom.
    func toggleZoom(_ terminal: TerminalView) {
        let id = ObjectIdentifier(terminal)
        if zoomed == id {
            zoomed = nil
        } else if (tree?.leaves.count ?? 0) > 1 {
            zoomed = id
        }
        update()
    }

    /// Ends another pane's zoom, so `terminal`'s pane is on screen.
    func unzoom(unless terminal: TerminalView) {
        guard let zoomed, zoomed != ObjectIdentifier(terminal) else { return }
        self.zoomed = nil
        update()
    }

    private func add(_ terminal: TerminalView) {
        let pane = PaneView(terminal: terminal)
        panes[ObjectIdentifier(terminal)] = pane
        addSubview(pane, positioned: .below, relativeTo: dividerViews.first)
    }

    private func update() {
        needsLayout = true
        updateDimming()
    }

    override func layout() {
        super.layout()
        guard let tree else { return }
        if let zoomed, let pane = panes[zoomed] {
            for (id, other) in panes {
                other.isHidden = id != zoomed
            }
            pane.frame = bounds
            dividerViews.forEach { $0.removeFromSuperview() }
            dividerViews = []
            return
        }
        let frames = tree.frames(in: bounds)
        for (id, pane) in panes {
            pane.isHidden = false
            if let frame = frames[id] {
                pane.frame = frame
            }
        }
        let dividers = tree.dividers(in: bounds)
        while dividerViews.count < dividers.count {
            let view = DividerView()
            view.onDrag = { [weak self] path, ratio in self?.setRatio(ratio, at: path) }
            addSubview(view)
            dividerViews.append(view)
        }
        while dividerViews.count > dividers.count {
            dividerViews.removeLast().removeFromSuperview()
        }
        for (view, divider) in zip(dividerViews, dividers) {
            view.divider = divider
        }
    }

    private func setRatio(_ ratio: Double, at path: [SplitBranch]) {
        tree = tree?.settingRatio(ratio, at: path)
        needsLayout = true
    }

    private func updateDimming() {
        let several = panes.count > 1 && zoomed == nil
        for pane in panes.values {
            let dim = several && pane.terminal !== focused
            pane.dimming = dim ? 1 - min(max(unfocusedOpacity, 0), 1) : 0
        }
    }
}

/// One pane: a terminal, with an overlay that dims it while it doesn't have focus.
@MainActor
private final class PaneView: NSView {
    let terminal: TerminalView
    private let overlay = DimOverlay()
    /// The find bar, while it's open.
    private(set) var findBar: FindBar?
    /// Keeps the find bar clear of the scrollbar.
    private var findBarTrailing: NSLayoutConstraint?
    private let scroller: TerminalScroller

    /// Opens the find bar at the top right (or focuses it if it's open).
    func showFindBar() {
        if findBar == nil {
            let bar = FindBar(terminal: terminal)
            bar.translatesAutoresizingMaskIntoConstraints = false
            bar.onClose = { [weak self] in
                guard let self else { return }
                self.findBar?.removeFromSuperview()
                self.findBar = nil
                self.window?.makeFirstResponder(self.terminal)
            }
            addSubview(bar)
            // Top right, 360 pt wide when there's room, never past the pane's left edge.
            let margin: CGFloat = 10
            let width = bar.widthAnchor.constraint(equalToConstant: 360)
            width.priority = .defaultHigh
            let trailing = bar.trailingAnchor.constraint(equalTo: trailingAnchor)
            findBarTrailing = trailing
            NSLayoutConstraint.activate([
                bar.topAnchor.constraint(equalTo: topAnchor, constant: margin),
                trailing,
                bar.leadingAnchor.constraint(greaterThanOrEqualTo: leadingAnchor, constant: margin),
                width,
            ])
            findBar = bar
            tile()
        }
        findBar?.focus()
    }

    /// Takes the colours from the terminal's own theme (its profile's): the dimming fades
    /// toward its background, which also fills the strip a legacy scrollbar takes.
    func updateDimColor() {
        let rgb = configBackgroundRgb(terminal.profile)
        let channels = [16, 8, 0].map { CGFloat((rgb >> $0) & 0xFF) / 255 }
        let background = NSColor(
            srgbRed: channels[0], green: channels[1], blue: channels[2], alpha: 1
        ).cgColor
        overlay.layer?.backgroundColor = background
        layer?.backgroundColor = background
        let dark = 0.299 * channels[0] + 0.587 * channels[1] + 0.114 * channels[2] < 0.5
        scroller.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    }

    /// Places the terminal and the scrollbar: a legacy one gets its own strip, so the grid is
    /// that much narrower; an overlay one lies over the text.
    func tile() {
        let reserved = TerminalScroller.reservedWidth
        let width = TerminalScroller.width
        scroller.scrollerStyle = NSScroller.preferredScrollerStyle
        terminal.frame = NSRect(
            x: 0, y: 0, width: max(bounds.width - reserved, 0), height: bounds.height)
        scroller.frame = NSRect(x: bounds.width - width, y: 0, width: width, height: bounds.height)
        scroller.strip.frame = NSRect(
            x: bounds.width - TerminalScroller.stripWidth, y: 0,
            width: TerminalScroller.stripWidth, height: bounds.height)
        findBarTrailing?.constant = -(10 + (AppConfig.shared.showScrollbar ? width : 0))
        updateScroller()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        tile()
    }

    private func updateScroller() {
        if let marks = terminal.searchMarks(seen: scroller.markGeneration) {
            scroller.setMarks(marks)
        }
        scroller.update(terminal.scrollPosition(), alternateScreen: terminal.alternateScreen)
    }

    @objc private func scrollerStyleChanged(_ notification: Notification) {
        tile()
    }

    /// How much the pane is dimmed: 0 (not at all) to 1 (hidden).
    var dimming: Double = 0 {
        didSet {
            overlay.isHidden = dimming <= 0
            overlay.alphaValue = CGFloat(dimming)
        }
    }

    init(terminal: TerminalView) {
        self.terminal = terminal
        scroller = TerminalScroller(terminal: terminal)
        super.init(frame: .zero)
        wantsLayer = true
        addSubview(terminal)
        // Under the scroller, which draws over it while it shows.
        addSubview(scroller.strip)
        addSubview(scroller)
        terminal.onScrollbarUpdate = { [weak self] in self?.updateScroller() }
        NotificationCenter.default.addObserver(
            self, selector: #selector(scrollerStyleChanged(_:)),
            name: NSScroller.preferredScrollerStyleDidChangeNotification, object: nil)
        overlay.frame = bounds
        overlay.autoresizingMask = [.width, .height]
        overlay.wantsLayer = true
        updateDimColor()
        overlay.isHidden = true
        addSubview(overlay)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("panes are made in code")
    }
}

/// The dimming layer: lets every click through to the terminal under it.
private final class DimOverlay: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// A divider between two panes: a thin line, with a wider area to grab and drag.
@MainActor
private final class DividerView: NSView {
    /// The area around the line that can be grabbed, in points.
    static let grabWidth: CGFloat = 6

    var divider: SplitDivider? {
        didSet { place() }
    }
    var onDrag: (([SplitBranch], Double) -> Void)?

    override var isFlipped: Bool { true }

    private func place() {
        guard let divider else { return }
        let half = Self.grabWidth / 2
        switch divider.axis {
        case .horizontal:
            frame = CGRect(
                x: divider.position - half, y: divider.span.minY, width: Self.grabWidth,
                height: divider.span.height)
        case .vertical:
            frame = CGRect(
                x: divider.span.minX, y: divider.position - half, width: divider.span.width,
                height: Self.grabWidth)
        }
        window?.invalidateCursorRects(for: self)
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let divider else { return }
        NSColor.separatorColor.setFill()
        let line =
            divider.axis == .horizontal
            ? NSRect(x: bounds.midX - 0.5, y: 0, width: 1, height: bounds.height)
            : NSRect(x: 0, y: bounds.midY - 0.5, width: bounds.width, height: 1)
        line.fill()
    }

    override func resetCursorRects() {
        guard let divider else { return }
        addCursorRect(bounds, cursor: divider.axis == .horizontal ? .resizeLeftRight : .resizeUpDown)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let divider, let superview else { return }
        let point = superview.convert(event.locationInWindow, from: nil)
        let span = divider.span
        let ratio: Double =
            divider.axis == .horizontal
            ? Double((point.x - span.minX) / max(span.width, 1))
            : Double((point.y - span.minY) / max(span.height, 1))
        onDrag?(divider.path, ratio)
    }
}
