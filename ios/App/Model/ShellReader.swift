import Foundation

/// Splits a shell line into the commands it runs, so it can be said in
/// words (`StepWords`). It is a reader, not a shell: it knows quotes,
/// pipes, redirects and here-documents, and expands nothing.
nonisolated enum ShellReader {
    struct Command: Sendable, Equatable {
        /// The command and its arguments, quotes taken off.
        var words: [String]
        /// The file its output goes to (`> path`).
        var writes: String? = nil
    }

    /// How much of a script is read. What a script is for is said early,
    /// and a whole program in a here-document need not be walked.
    static let limit = 4_000

    /// The commands in order. In a pipeline the first is what it is about;
    /// the rest (`| tail -40`) only shape what it prints and are left out.
    static func commands(in script: String) -> [Command] {
        let text = Array(script.prefix(limit))
        var commands: [Command] = []
        var words: [String] = []
        var writes: String?
        var word = ""
        var inWord = false
        var piped = false
        var heredocs: [String] = []
        /// What the next word is, after a redirect.
        enum Next { case argument, target, ignored, heredoc }
        var next = Next.argument
        var i = 0

        func peek(_ offset: Int = 1) -> Character? { i + offset < text.count ? text[i + offset] : nil }

        func endWord() {
            guard inWord else { return }
            switch next {
            case .argument: words.append(word)
            case .target: if word != "/dev/null" { writes = word }
            case .ignored: break
            case .heredoc: heredocs.append(word)
            }
            next = .argument
            word = ""
            inWord = false
        }
        func endCommand(pipes: Bool = false) {
            endWord()
            if !piped, !words.isEmpty || writes != nil { commands.append(Command(words: words, writes: writes)) }
            words = []
            writes = nil
            piped = pipes
        }
        /// Takes what is between here and `end` into the word as it stands.
        func quoted(until end: Character, escapes: Bool) {
            inWord = true
            i += 1
            while i < text.count, text[i] != end {
                if escapes, text[i] == "\\", let escaped = peek() {
                    word.append(escaped)
                    i += 2
                    continue
                }
                word.append(text[i])
                i += 1
            }
        }

        while i < text.count {
            let c = text[i]
            switch c {
            case "\\":
                if let escaped = peek() {
                    if !escaped.isNewline { word.append(escaped); inWord = true }
                    i += 1
                }
            case "'": quoted(until: "'", escapes: false)
            case "\"": quoted(until: "\"", escapes: true)
            case "`": quoted(until: "`", escapes: true)
            case "$" where peek() == "(":
                // A command inside a word: part of the word, whole.
                var depth = 0
                inWord = true
                while i < text.count {
                    word.append(text[i])
                    if text[i] == "(" { depth += 1 }
                    if text[i] == ")" { depth -= 1; if depth == 0 { break } }
                    i += 1
                }
            case "#" where !inWord:
                while let following = peek(), !following.isNewline { i += 1 }
            case " ", "\t": endWord()
            case _ where c.isNewline:
                endWord()
                for end in heredocs {
                    // The document's own lines, up to its end mark.
                    while i < text.count {
                        let start = i + 1
                        i = start
                        while i < text.count, !text[i].isNewline { i += 1 }
                        guard start < text.count else { break }
                        if String(text[start..<i]).trimmingCharacters(in: .whitespaces) == end { break }
                    }
                }
                heredocs = []
                endCommand()
            case ";": endCommand()
            case "&":
                if peek() == ">" {
                    endWord()
                    next = .ignored
                    i += 1
                } else {
                    if peek() == "&" { i += 1 }
                    endCommand()
                }
            case "|":
                let either = peek() == "|"
                if either { i += 1 }
                endCommand(pipes: !either)
            case ">":
                // `2>` names the stream before it, not an argument.
                let errors = inWord && word.allSatisfy(\.isNumber) && word != "1"
                if inWord, word.allSatisfy(\.isNumber) { word = ""; inWord = false }
                endWord()
                if peek() == ">" { i += 1 }
                if peek() == "&" {
                    i += 1
                    while let digit = peek(), digit.isNumber || digit == "-" { i += 1 }
                } else {
                    next = errors ? .ignored : .target
                }
            case "<":
                endWord()
                if peek() == "<", peek(2) == "<" {
                    i += 2
                    next = .ignored
                } else if peek() == "<" {
                    i += 1
                    if peek() == "-" { i += 1 }
                    next = .heredoc
                } else {
                    next = .ignored
                }
            case "(" where !inWord: break
            case ")" where !inWord || !word.contains("("): endCommand()
            case "{" where !inWord && (peek().map { $0.isWhitespace } ?? true): break
            case "}" where !inWord: break
            default:
                word.append(c)
                inWord = true
            }
            i += 1
        }
        endCommand()
        return commands
    }
}
