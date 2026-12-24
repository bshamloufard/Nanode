import Foundation

/// How a C-like, script or data language reads: enough to find its
/// comments, strings, numbers and words.
nonisolated struct Grammar: Sendable, Hashable {
    struct StringRule: Sendable, Hashable {
        let open: [UInt16]
        let close: [UInt16]
        /// Runs past the end of a line.
        let multiline: Bool
        /// A backslash escapes the next character.
        let escapes: Bool

        init(_ delimiter: String, multiline: Bool = false, escapes: Bool = true) {
            open = Array(delimiter.utf16)
            close = open
            self.multiline = multiline
            self.escapes = escapes
        }
    }

    struct BlockComment: Sendable, Hashable {
        let open: [UInt16]
        let close: [UInt16]
    }

    var keywords: Set<String> = []
    var constants: Set<String> = []
    var types: Set<String> = []
    var lineComments: [[UInt16]]
    var blockComments: [BlockComment]
    var strings: [StringRule]
    var numbers: Bool
    /// `@decorator`, `#[attribute]`, `@media`: the mark and the word after it.
    var decorator: UInt16?
    /// `#include`, `#if`: the whole line.
    var directive: UInt16?
    /// `$name`, `@name`: the mark and the word after it.
    var variable: UInt16?
    /// Characters a word may start with besides letters and `_`.
    var identifierStart: Set<UInt16>
    /// Characters a word may hold after its first besides letters, digits and `_`.
    var identifierExtra: Set<UInt16>
    var caseInsensitive: Bool
    var callsAreFunctions: Bool
    var capitalizedAreTypes: Bool
    /// A word or string followed by one of these is a key.
    var keySeparators: Set<UInt16>
    /// `name!(…)` is a call (Rust's macros).
    var macros: Bool
    /// `12px`, `1.5em`: a number takes the letters after it.
    var unitsAfterNumbers: Bool

    init(
        keywords: Set<String> = [], constants: Set<String> = [], types: Set<String> = [],
        lineComments: [String] = ["//"], blockComments: [(String, String)] = [("/*", "*/")],
        strings: [StringRule], numbers: Bool = true, decorator: Character? = nil, directive: Character? = nil,
        variable: Character? = nil, identifierStart: String = "", caseInsensitive: Bool = false,
        callsAreFunctions: Bool = true, capitalizedAreTypes: Bool = true, keySeparators: Set<Character> = [],
        identifierExtra: String = "", macros: Bool = false, unitsAfterNumbers: Bool = false
    ) {
        self.keywords = caseInsensitive ? Set(keywords.map { $0.lowercased() }) : keywords
        self.constants = constants
        self.types = caseInsensitive ? Set(types.map { $0.lowercased() }) : types
        self.lineComments = lineComments.map { Array($0.utf16) }
        self.blockComments = blockComments.map { BlockComment(open: Array($0.0.utf16), close: Array($0.1.utf16)) }
        self.strings = strings
        self.numbers = numbers
        self.decorator = decorator.flatMap { $0.utf16.first }
        self.directive = directive.flatMap { $0.utf16.first }
        self.variable = variable.flatMap { $0.utf16.first }
        self.identifierStart = Set(identifierStart.utf16)
        self.identifierExtra = Set(identifierExtra.utf16)
        self.caseInsensitive = caseInsensitive
        self.callsAreFunctions = callsAreFunctions
        self.capitalizedAreTypes = capitalizedAreTypes
        self.keySeparators = Set(keySeparators.compactMap { $0.utf16.first })
        self.macros = macros
        self.unitsAfterNumbers = unitsAfterNumbers
    }
}
