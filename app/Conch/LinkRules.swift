import Foundation
import UniformTypeIdentifiers

/// What ⌘-click does with a link and how it's shown. Pure, so it's testable without the app.
enum LinkRules {
    /// The longest link opened without asking, in bytes.
    private static let directLength = 4096
    /// The longest link shown in an alert, in characters.
    private static let shownLength = 300

    /// The URL to open for `link` without asking, or `nil` to ask first. Only web and mail
    /// links, and files on this Mac (`hostName`): any program's output can make a link, and
    /// other schemes start apps with whatever it says.
    static func directURL(_ link: String, hostName: String) -> URL? {
        guard link.utf8.count <= directLength,
            !link.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }),
            let url = URL(string: link), let scheme = url.scheme?.lowercased()
        else { return nil }
        switch scheme {
        case "http", "https", "mailto":
            return url
        case "file":
            let host = (url.host(percentEncoded: false) ?? "").lowercased()
            let path = url.path(percentEncoded: false)
            guard ["", "localhost", hostName.lowercased()].contains(host), path.hasPrefix("/")
            else { return nil }
            // Without the host: it's this Mac.
            return URL(fileURLWithPath: path)
        default:
            return nil
        }
    }

    /// What ⌘-click does with a file on this Mac.
    enum FileAction: Equatable {
        /// Open it in its default app.
        case open
        /// Show it in Finder.
        case reveal
        /// Opening it would (or might) run something: ask first.
        case ask
    }

    /// What the file system says about a link's target.
    struct FileFacts {
        var isDirectory: Bool
        var isRegularFile: Bool
        var isPackage: Bool
        var isExecutable: Bool
        var isAlias: Bool
        var type: UTType?
        var pathExtension: String
    }

    /// Types whose files are only shown when opened: the ones opened without asking.
    private static let shownTypes: [UTType] = [.text, .image, .pdf, .audiovisualContent]
    /// Among those, the ones that may run all the same.
    private static let runningTypes: [UTType] = [.executable, .script]
    private static let launchingExtensions: Set<String> = [
        "command", "tool", "terminal", "webloc", "inetloc", "fileloc", "workflow", "pkg", "mpkg",
        "dmg", "jar", "scpt", "scptd", "applescript", "mobileconfig",
    ]

    /// Any program's output can make a link to any file here, so only a plain file of a kind
    /// that's merely shown is opened unasked. (An alias is asked about: what it points to isn't
    /// what was checked. A folder, bundles included, is only shown in Finder.)
    static func fileAction(_ file: FileFacts) -> FileAction {
        if file.isAlias {
            return .ask
        }
        if file.isDirectory {
            return .reveal
        }
        guard file.isRegularFile, !file.isPackage, !file.isExecutable, let type = file.type,
            shownTypes.contains(where: { type.conforms(to: $0) }),
            !runningTypes.contains(where: { type.conforms(to: $0) }),
            !launchingExtensions.contains(file.pathExtension.lowercased())
        else { return .ask }
        return .open
    }

    /// Endings of file names that are also top-level domains: a bare `README.md` is a file.
    private static let fileExtensions: Set<String> = [
        "md", "rs", "py", "sh", "pl", "so", "cc", "ts", "zip", "mov", "app",
    ]

    /// The question to ask before opening a hyperlink whose visible text (`shown`) names another
    /// host than the one it goes to (`target`), or `nil` if it doesn't.
    static func mismatchWarning(shown: String?, target: String) -> String? {
        guard let shown else { return nil }
        let url = URL(string: target)
        let goesTo =
            url?.scheme?.lowercased() == "mailto" ? namedHost(target) : url.flatMap(host(of:))
        let words = shown.split { $0.isWhitespace || "()[]<>{}\"'`,".contains($0) }
        for word in words {
            guard let named = namedHost(String(word)), named != goesTo else { continue }
            let destination = goesTo ?? "\(url?.scheme ?? "an unknown"):"
            return "Open this link? It shows \(self.shown(named)) but goes to "
                + self.shown(destination)
        }
        return nil
    }

    /// A URL's host as hosts are compared: lower case, without `www.` or a final dot.
    private static func host(of url: URL) -> String? {
        guard var host = url.host()?.lowercased() else { return nil }
        if host.hasSuffix(".") { host.removeLast() }
        if host.hasPrefix("www.") { host.removeFirst(4) }
        return host.isEmpty ? nil : host
    }

    /// The host `word` names, if it reads as a URL, a mail address or a domain.
    private static func namedHost(_ word: String) -> String? {
        var text = Substring(word)
        while let last = text.last, ".:;!?".contains(last) { text.removeLast() }
        if text.contains("://") {
            return URL(string: String(text)).flatMap(host(of:))
        }
        if text.lowercased().hasPrefix("mailto:") { text = text.dropFirst(7) }
        var name = text.prefix { !"/?#".contains($0) }
        let hasPath = name.endIndex != text.endIndex
        let hasUser = name.contains("@")
        if let at = name.lastIndex(of: "@") { name = name[name.index(after: at)...] }
        if let colon = name.lastIndex(of: ":"),
            name[name.index(after: colon)...].allSatisfy(\.isNumber)
        {
            name = name[..<colon]
        }
        let labels = name.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count > 1, let top = labels.last?.lowercased(),
            top.count > 1, top.allSatisfy(\.isLetter) || top.hasPrefix("xn--"),
            labels.allSatisfy({ label in
                !label.isEmpty && label.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" }
            }),
            hasPath || hasUser || labels[0].lowercased() == "www" || !fileExtensions.contains(top)
        else { return nil }
        return URL(string: "http://\(name)").flatMap(host(of:))
    }

    /// `text` as an alert shows it: shortened, and without characters that hide or reorder what's
    /// there (controls, line breaks, bidirectional overrides).
    static func shown(_ text: String) -> String {
        var clean = String.UnicodeScalarView()
        for scalar in text.unicodeScalars.prefix(shownLength + 1) {
            switch scalar.properties.generalCategory {
            case .control, .format, .lineSeparator, .paragraphSeparator: clean.append("\u{fffd}")
            default: clean.append(scalar)
            }
        }
        let shown = String(clean)
        return clean.count <= shownLength ? shown : shown.prefix(shownLength - 1) + "\u{2026}"
    }
}

/// What the clipboard prompt says.
enum ClipboardRules {
    static func title(program: String) -> String {
        let name = program.isEmpty ? "A program" : "\u{201c}\(LinkRules.shown(program))\u{201d}"
        return "\(name) wants to read the clipboard"
    }
}
