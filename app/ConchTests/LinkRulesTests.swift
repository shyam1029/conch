import Foundation
import Testing
import UniformTypeIdentifiers

// LinkRules.swift is compiled into this test bundle.

@Suite("Links and clipboard requests")
struct LinkRulesTests {
    private func opens(_ url: String) -> String? {
        LinkRules.directURL(url, hostName: "Mac.local")?.absoluteString
    }

    @Test func webAndMailLinksOpenDirectly() {
        #expect(opens("http://a.example/x?q=1#t") == "http://a.example/x?q=1#t")
        #expect(opens("HTTPS://a.example") == "HTTPS://a.example")
        #expect(opens("mailto:me@a.example") == "mailto:me@a.example")
    }

    @Test func filesOnThisMacOpenWithoutTheirHostName() {
        #expect(opens("file:///tmp/a%20b.txt") == "file:///tmp/a%20b.txt")
        #expect(opens("file://localhost/tmp/a") == "file:///tmp/a")
        #expect(opens("file://mac.LOCAL/tmp/a") == "file:///tmp/a")
        #expect(opens("file://Mac/tmp/a") == nil, "not the whole host name")
        #expect(opens("file://server/share/a") == nil)
        #expect(opens("file:a") == nil)
    }

    @Test func anythingElseAsksFirst() {
        #expect(opens("ssh://a.example") == nil)
        #expect(opens("javascript:alert(1)") == nil)
        #expect(opens("x-apple.systempreferences:") == nil)
        #expect(opens("no scheme") == nil)
        #expect(opens("http://a.example/\u{1b}[2J") == nil)
        #expect(opens("http://a.example/\n") == nil)
        let long = "http://a.example/" + String(repeating: "a", count: 4096 - 17)
        #expect(opens(long) == long)
        #expect(opens(long + "a") == nil)
    }

    /// What happens to a plain file called `name` (its type from the extension).
    private func file(
        _ name: String, executable: Bool = false, alias: Bool = false, package: Bool = false,
        directory: Bool = false
    ) -> LinkRules.FileAction {
        let pathExtension = (name as NSString).pathExtension
        return LinkRules.fileAction(
            LinkRules.FileFacts(
                isDirectory: directory, isRegularFile: !directory && !alias, isPackage: package,
                isExecutable: executable, isAlias: alias,
                type: UTType(filenameExtension: pathExtension), pathExtension: pathExtension))
    }

    @Test func documentsOpenAndFoldersAreShown() {
        for name in ["a.txt", "a.png", "a.pdf", "a.md", "a.swift", "a.mp3", "a.mp4"] {
            #expect(file(name) == .open, "\(name)")
        }
        #expect(file("folder", directory: true) == .reveal)
        #expect(file("folder", executable: true, directory: true) == .reveal)
        // Showing a bundle in Finder runs nothing.
        #expect(file("Some.app", package: true, directory: true) == .reveal)
    }

    @Test func whatIsNotKnownToBeOnlyShownAsksFirst() {
        for name in ["README", "a.zip", "a.docx", "a.unknownkind", "a.mobileconfig"] {
            #expect(file(name) == .ask, "\(name)")
        }
    }

    @Test func whatWouldRunAsksFirst() {
        #expect(file("tool", executable: true) == .ask)
        #expect(file("a.txt", executable: true) == .ask)
        #expect(file("link", alias: true) == .ask)
        for name in ["a.sh", "a.zsh", "a.py", "a.app", "a.exe"] {
            #expect(file(name) == .ask, "\(name)")
        }
    }

    @Test func filesThatStartSomethingAskWhateverTheirFlags() {
        for name in [
            "a.command", "a.tool", "a.terminal", "a.webloc", "a.inetloc", "a.fileloc", "a.pkg",
            "a.mpkg", "a.dmg", "a.jar", "a.scpt", "a.applescript", "A.COMMAND",
        ] {
            #expect(file(name) == .ask, "\(name)")
        }
    }

    @Test func theShownURLIsShortenedWithoutHiddenCharacters() {
        #expect(LinkRules.shown("ssh://a.example") == "ssh://a.example")
        #expect(LinkRules.shown("a\u{202e}b\nc") == "a\u{fffd}b\u{fffd}c")
        let shown = LinkRules.shown(String(repeating: "x", count: 1000))
        #expect(shown == String(repeating: "x", count: 299) + "\u{2026}")
    }

    private func warns(_ shown: String?, _ target: String) -> String? {
        LinkRules.mismatchWarning(shown: shown, target: target)
    }

    @Test func aLinkShowingOneHostAndGoingToAnotherIsPointedOut() {
        #expect(
            warns("https://bank.example/login", "https://evil.example/x")
                == "Open this link? It shows bank.example but goes to evil.example")
        #expect(
            warns("see bank.example.", "http://evil.example")
                == "Open this link? It shows bank.example but goes to evil.example")
        for (shown, target) in [
            ("bank.example/login", "https://bank.example.evil.example"),
            ("(www.bank.example)", "https://evil.example"),
            ("HTTPS://bank.example", "file:///tmp/a"),
            ("me@bank.example", "mailto:me@evil.example"),
            ("https://evil.example@bank.example", "https://evil.example"),
            ("\u{430}pple.com", "https://apple.com"),
            ("bank.example", "ssh://evil.example"),
        ] {
            #expect(warns(shown, target) != nil, "\(shown) -> \(target)")
        }
    }

    @Test func aLinkThatShowsItsOwnHostOrNoHostOpensAsUsual() {
        for (shown, target) in [
            ("https://Bank.example/a", "https://bank.example./b"),
            ("www.bank.example", "https://bank.example/login"),
            ("bank.example:8080/a", "http://bank.example:8080/a"),
            ("me@bank.example", "mailto:me@bank.example"),
            ("the docs", "https://evil.example"),
            ("version 1.2.3, e.g. this", "https://evil.example"),
            ("README.md", "https://forge.example/readme"),
            ("src/main.rs:12", "file://Mac.local/src/main.rs"),
        ] {
            #expect(warns(shown, target) == nil, "\(shown) -> \(target)")
        }
        #expect(warns(nil, "https://evil.example") == nil, "a URL written as text")
    }

    @Test func theClipboardPromptNamesTheProgramIfItGaveOne() {
        #expect(ClipboardRules.title(program: "") == "A program wants to read the clipboard")
        #expect(ClipboardRules.title(program: "tmux") == "\u{201c}tmux\u{201d} wants to read the clipboard")
        #expect(
            ClipboardRules.title(program: "a\u{202e}b")
                == "\u{201c}a\u{fffd}b\u{201d} wants to read the clipboard")
    }
}
