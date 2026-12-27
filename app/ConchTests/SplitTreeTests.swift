import CoreGraphics
import Foundation
import Testing

// SplitTree.swift is compiled into this test bundle (no host app needed).

@Suite("Split tree")
struct SplitTreeTests {
    let area = CGRect(x: 0, y: 0, width: 800, height: 600)

    @Test func splittingPutsTheNewPaneAfterTheOld() {
        let tree = SplitTree.leaf(1).splitting(1, axis: .horizontal, adding: 2)
        #expect(tree.leaves == [1, 2])
        let frames = tree.frames(in: area)
        #expect(frames[1] == CGRect(x: 0, y: 0, width: 400, height: 600))
        #expect(frames[2] == CGRect(x: 400, y: 0, width: 400, height: 600))
    }

    @Test func stackedPanesGoTopToBottom() {
        // Frames use a top-left origin, like the panes on screen.
        let tree = SplitTree.leaf(1).splitting(1, axis: .vertical, adding: 2)
        let frames = tree.frames(in: area)
        #expect(frames[1] == CGRect(x: 0, y: 0, width: 800, height: 300))
        #expect(frames[2] == CGRect(x: 0, y: 300, width: 800, height: 300))
    }

    @Test func splittingANestedPaneSplitsOnlyIt() {
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .splitting(2, axis: .vertical, adding: 3)
        #expect(tree.leaves == [1, 2, 3])
        let frames = tree.frames(in: area)
        #expect(frames[1] == CGRect(x: 0, y: 0, width: 400, height: 600))
        #expect(frames[2] == CGRect(x: 400, y: 0, width: 400, height: 300))
        #expect(frames[3] == CGRect(x: 400, y: 300, width: 400, height: 300))
    }

    @Test func removingAPaneGivesItsSpaceToItsSibling() {
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .splitting(2, axis: .vertical, adding: 3)
        let without3 = tree.removing(3)
        #expect(without3 == SplitTree.leaf(1).splitting(1, axis: .horizontal, adding: 2))
        let without1 = tree.removing(1)
        #expect(without1 == SplitTree.leaf(2).splitting(2, axis: .vertical, adding: 3))
        #expect(SplitTree.leaf(1).removing(1) == nil)
        #expect(tree.removing(42) == tree, "removing a pane that isn't there changes nothing")
    }

    @Test func movingFocusFindsTheNeighbourInThatDirection() {
        // 1 | 2
        //   | 3
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .splitting(2, axis: .vertical, adding: 3)
        #expect(tree.neighbor(of: 1, toward: .right, in: area) == 2, "a tie goes to the top one")
        #expect(tree.neighbor(of: 2, toward: .left, in: area) == 1)
        #expect(tree.neighbor(of: 3, toward: .left, in: area) == 1)
        #expect(tree.neighbor(of: 2, toward: .down, in: area) == 3)
        #expect(tree.neighbor(of: 3, toward: .up, in: area) == 2)
        #expect(tree.neighbor(of: 1, toward: .left, in: area) == nil)
        #expect(tree.neighbor(of: 2, toward: .up, in: area) == nil)
    }

    @Test func previousAndNextPaneGoThroughThePanesInOrderAndWrap() {
        // 1 | (2 over 3) | 4: left to right, top to bottom.
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .splitting(2, axis: .horizontal, adding: 4)
            .splitting(2, axis: .vertical, adding: 3)
        #expect([1, 2, 3, 4].map { tree.pane(1, from: $0) } == [2, 3, 4, 1])
        #expect([1, 2, 3, 4].map { tree.pane(-1, from: $0) } == [4, 1, 2, 3])
        #expect(SplitTree.leaf(1).pane(1, from: 1) == nil, "one pane: nowhere to go")
        #expect(tree.pane(1, from: 9) == nil, "no such pane")
    }

    @Test func ratiosAreKeptAndClamped() {
        let tree = SplitTree.split(axis: .horizontal, ratio: 0.25, first: .leaf(1), second: .leaf(2))
        #expect(tree.frames(in: area)[1]?.width == 200)
        let clamped = SplitTree.split(axis: .horizontal, ratio: 2, first: .leaf(1), second: .leaf(2))
        #expect((clamped.frames(in: area)[2]?.width ?? 0) > 0, "each pane keeps some space")
    }

    @Test func dividersSitBetweenTheirPanesAndMoveThem() {
        // 1 | 2
        //   | 3
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .splitting(2, axis: .vertical, adding: 3)
        let dividers = tree.dividers(in: area)
        #expect(dividers.count == 2)
        #expect(dividers[0].path == [] && dividers[0].axis == .horizontal)
        #expect(dividers[0].position == 400 && dividers[0].span == CGRect(x: 0, y: 0, width: 800, height: 600))
        #expect(dividers[1].path == [.second] && dividers[1].axis == .vertical)
        #expect(dividers[1].position == 300 && dividers[1].span == CGRect(x: 400, y: 0, width: 400, height: 600))
        let moved = tree.settingRatio(0.75, at: [.second])
        #expect(moved.frames(in: area)[2] == CGRect(x: 400, y: 0, width: 400, height: 450))
        #expect(tree.settingRatio(0.25, at: [.first]) == tree, "a path to a pane changes nothing")
    }

    @Test func leavesCanBeMappedKeepingTheLayout() {
        let tree = SplitTree.leaf(1)
            .splitting(1, axis: .horizontal, adding: 2)
            .settingRatio(0.3, at: [])
        let mapped = tree.mapLeaves { "pane \($0)" }
        #expect(mapped == SplitTree.split(
            axis: .horizontal, ratio: 0.3, first: .leaf("pane 1"), second: .leaf("pane 2")))
    }

    @Test func aLayoutSurvivesBeingSavedAndRead() throws {
        let tree = SplitTree.leaf("a")
            .splitting("a", axis: .horizontal, adding: "b")
            .splitting("b", axis: .vertical, adding: "c")
        let data = try JSONEncoder().encode(tree)
        #expect(try JSONDecoder().decode(SplitTree<String>.self, from: data) == tree)
    }
}
