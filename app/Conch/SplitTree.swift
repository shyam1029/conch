import CoreGraphics

/// How a split divides its space.
enum SplitAxis: Equatable, Sendable {
    /// Side by side: the first pane on the left.
    case horizontal
    /// Stacked: the first pane on top.
    case vertical
}

/// A direction to move focus between panes.
enum SplitDirection: Sendable {
    case left, right, up, down
}

/// Which child of a split.
enum SplitBranch: Equatable, Sendable {
    case first, second
}

/// The line between a split's two children, for dragging.
struct SplitDivider: Equatable {
    /// The split's place in the tree (from the root).
    var path: [SplitBranch]
    var axis: SplitAxis
    /// Where the line is: an x for side-by-side panes, a y for stacked ones.
    var position: CGFloat
    /// The whole area the split divides (dragging the line sets the ratio within it).
    var span: CGRect
}

/// How a tab's area is divided into panes: a binary tree of splits whose leaves are panes.
/// A value type, so the layout logic is tested without any views. Frames use a top-left origin.
indirect enum SplitTree<ID: Hashable>: Equatable {
    case leaf(ID)
    /// `ratio` is the first child's share of the space (kept between 0.1 and 0.9).
    case split(axis: SplitAxis, ratio: Double, first: SplitTree, second: SplitTree)

    /// The panes, first to last (left to right, top to bottom).
    var leaves: [ID] {
        switch self {
        case .leaf(let id): [id]
        case .split(_, _, let first, let second): first.leaves + second.leaves
        }
    }

    /// Splits pane `id` in two along `axis`, the new pane `new` after it (right or below), each
    /// with half the space. Unchanged if there's no pane `id`.
    func splitting(_ id: ID, axis: SplitAxis, adding new: ID) -> SplitTree {
        switch self {
        case .leaf(let leaf) where leaf == id:
            .split(axis: axis, ratio: 0.5, first: self, second: .leaf(new))
        case .leaf:
            self
        case .split(let splitAxis, let ratio, let first, let second):
            .split(
                axis: splitAxis, ratio: ratio,
                first: first.splitting(id, axis: axis, adding: new),
                second: second.splitting(id, axis: axis, adding: new))
        }
    }

    /// The tree without pane `id`: its sibling takes the space they shared. `nil` if `id` was
    /// the only pane; unchanged if there's no pane `id`.
    func removing(_ id: ID) -> SplitTree? {
        switch self {
        case .leaf(let leaf):
            return leaf == id ? nil : self
        case .split(let axis, let ratio, let first, let second):
            guard let newFirst = first.removing(id) else { return second }
            guard let newSecond = second.removing(id) else { return first }
            return .split(axis: axis, ratio: ratio, first: newFirst, second: newSecond)
        }
    }

    /// Each pane's frame within `rect`.
    func frames(in rect: CGRect) -> [ID: CGRect] {
        var frames: [ID: CGRect] = [:]
        collectFrames(in: rect, into: &frames)
        return frames
    }

    private func collectFrames(in rect: CGRect, into frames: inout [ID: CGRect]) {
        switch self {
        case .leaf(let id):
            frames[id] = rect
        case .split(let axis, let ratio, let first, let second):
            let (a, b) = Self.divide(rect, axis: axis, ratio: ratio)
            first.collectFrames(in: a, into: &frames)
            second.collectFrames(in: b, into: &frames)
        }
    }

    /// `rect` divided along `axis`, the first part getting `ratio` (clamped to 0.1...0.9).
    private static func divide(_ rect: CGRect, axis: SplitAxis, ratio: Double) -> (CGRect, CGRect) {
        let share = CGFloat(min(max(ratio, 0.1), 0.9))
        switch axis {
        case .horizontal:
            let width = (rect.width * share).rounded()
            return (
                CGRect(x: rect.minX, y: rect.minY, width: width, height: rect.height),
                CGRect(
                    x: rect.minX + width, y: rect.minY, width: rect.width - width,
                    height: rect.height)
            )
        case .vertical:
            let height = (rect.height * share).rounded()
            return (
                CGRect(x: rect.minX, y: rect.minY, width: rect.width, height: height),
                CGRect(
                    x: rect.minX, y: rect.minY + height, width: rect.width,
                    height: rect.height - height)
            )
        }
    }

    /// Every split's divider within `rect`, outer splits first.
    func dividers(in rect: CGRect) -> [SplitDivider] {
        var dividers: [SplitDivider] = []
        collectDividers(in: rect, path: [], into: &dividers)
        return dividers
    }

    private func collectDividers(
        in rect: CGRect, path: [SplitBranch], into dividers: inout [SplitDivider]
    ) {
        guard case .split(let axis, let ratio, let first, let second) = self else { return }
        let (a, b) = Self.divide(rect, axis: axis, ratio: ratio)
        let position = axis == .horizontal ? a.maxX : a.maxY
        dividers.append(SplitDivider(path: path, axis: axis, position: position, span: rect))
        first.collectDividers(in: a, path: path + [.first], into: &dividers)
        second.collectDividers(in: b, path: path + [.second], into: &dividers)
    }

    /// The tree with the split at `path` given `ratio` (unchanged if `path` doesn't lead to a
    /// split).
    func settingRatio(_ ratio: Double, at path: [SplitBranch]) -> SplitTree {
        guard case .split(let axis, let current, let first, let second) = self else { return self }
        guard let step = path.first else {
            return .split(axis: axis, ratio: min(max(ratio, 0.1), 0.9), first: first, second: second)
        }
        let rest = Array(path.dropFirst())
        switch step {
        case .first:
            return .split(
                axis: axis, ratio: current, first: first.settingRatio(ratio, at: rest),
                second: second)
        case .second:
            return .split(
                axis: axis, ratio: current, first: first,
                second: second.settingRatio(ratio, at: rest))
        }
    }

    /// The pane `step` places after `id` (before it, if negative) in `leaves` order, wrapping
    /// around; `nil` if there's no other pane, or no pane `id`.
    func pane(_ step: Int, from id: ID) -> ID? {
        let panes = leaves
        guard panes.count > 1, let index = panes.firstIndex(of: id) else { return nil }
        return panes[((index + step) % panes.count + panes.count) % panes.count]
    }

    /// The pane next to `id` in `direction` (as laid out in `rect`): among the panes beyond its
    /// edge that overlap it, the nearest; then the one overlapping most; then the top or left
    /// one. `nil` at the edge.
    func neighbor(of id: ID, toward direction: SplitDirection, in rect: CGRect) -> ID? {
        let frames = frames(in: rect)
        guard let from = frames[id] else { return nil }
        let epsilon: CGFloat = 0.5
        let candidates = frames.compactMap { other, frame -> (ID, CGFloat, CGFloat, CGFloat)? in
            guard other != id else { return nil }
            let distance: CGFloat
            let overlap: CGFloat
            switch direction {
            case .left:
                guard frame.maxX <= from.minX + epsilon else { return nil }
                distance = from.minX - frame.maxX
                overlap = min(frame.maxY, from.maxY) - max(frame.minY, from.minY)
            case .right:
                guard frame.minX >= from.maxX - epsilon else { return nil }
                distance = frame.minX - from.maxX
                overlap = min(frame.maxY, from.maxY) - max(frame.minY, from.minY)
            case .up:
                guard frame.maxY <= from.minY + epsilon else { return nil }
                distance = from.minY - frame.maxY
                overlap = min(frame.maxX, from.maxX) - max(frame.minX, from.minX)
            case .down:
                guard frame.minY >= from.maxY - epsilon else { return nil }
                distance = frame.minY - from.maxY
                overlap = min(frame.maxX, from.maxX) - max(frame.minX, from.minX)
            }
            guard overlap > epsilon else { return nil }
            let position = direction == .left || direction == .right ? frame.minY : frame.minX
            return (other, distance, overlap, position)
        }
        return candidates.min { a, b in
            if a.1 != b.1 { return a.1 < b.1 }
            if a.2 != b.2 { return a.2 > b.2 }
            return a.3 < b.3
        }?.0
    }
}

extension SplitAxis: Codable {}

extension SplitTree {
    /// The same layout with each pane's identifier transformed (first to last).
    func mapLeaves<T: Hashable>(_ transform: (ID) throws -> T) rethrows -> SplitTree<T> {
        switch self {
        case .leaf(let id):
            .leaf(try transform(id))
        case .split(let axis, let ratio, let first, let second):
            .split(
                axis: axis, ratio: ratio,
                first: try first.mapLeaves(transform), second: try second.mapLeaves(transform))
        }
    }
}

/// A layout can be saved (for restoring windows) when its panes can.
extension SplitTree: Codable where ID: Codable {}

extension SplitTree: Sendable where ID: Sendable {}
