import Foundation

// Syntax highlighting, on the phone: which language a file is, and the
// spans of its text that are a keyword, a string, a comment and so on. A
// small scanner per family of languages, not a parser: it reads well-formed
// code right and never fails on the rest, which only reads plainer.
//
// Ranges are in UTF-16, as NSString and UITextView count.

/// What a span of code is, which picks its colour (`CodePalette`).
nonisolated enum SyntaxKind: Sendable, Hashable, CaseIterable {
    case keyword
    case string
    case number
    /// `true`, `None`, `null`, an HTML entity.
    case constant
    case comment
    /// A type: a built-in one, or a capitalised name.
    case type
    /// A name followed by `(`.
    case function
    /// A key (JSON, YAML, CSS) or an attribute (HTML).
    case property
    /// An HTML or XML tag's name.
    case tag
    /// A decorator, an annotation, a preprocessor line, a shell variable.
    case meta
}

nonisolated struct SyntaxSpan: Sendable, Hashable {
    var location: Int
    var length: Int
    var kind: SyntaxKind
}

// MARK: - Languages

/// A language the reader colours, picked by the file's name.
nonisolated struct CodeLanguage: Sendable, Hashable {
    /// What the reader calls it: "Python", "HTML".
    let name: String
    fileprivate let family: Family

    fileprivate enum Family: Sendable, Hashable {
        case code(Grammar)
        case markup
        case markdown
    }

    /// The language of a file called `fileName` ("src/app.py",
    /// "Dockerfile"), or nil for plain text.
    static func of(fileName: String) -> CodeLanguage? {
        let base = fileName.split(separator: "/").last.map(String.init) ?? fileName
        let lower = base.lowercased()
        switch lower {
        case "dockerfile", "containerfile": return .dockerfile
        case "makefile", "gnumakefile", "justfile": return .make
        case "gemfile", "rakefile", "podfile", "fastfile", "brewfile": return .ruby
        case ".gitignore", ".dockerignore", ".gitattributes", ".npmignore": return .ignoreFile
        case ".env", ".envrc": return .shell
        case "cargo.lock", "poetry.lock", "uv.lock": return .toml
        default: break
        }
        if lower.hasPrefix(".env.") { return .shell }
        if lower.hasPrefix("dockerfile.") { return .dockerfile }
        guard let dot = lower.lastIndex(of: "."), dot != lower.startIndex else { return nil }
        return byExtension[String(lower[lower.index(after: dot)...])]
    }

    private static let byExtension: [String: CodeLanguage] = {
        var map: [String: CodeLanguage] = [:]
        func add(_ language: CodeLanguage, _ extensions: String...) {
            for e in extensions { map[e] = language }
        }
        add(.swift, "swift")
        add(.javaScript, "js", "mjs", "cjs", "jsx")
        add(.typeScript, "ts", "mts", "cts", "tsx")
        add(.python, "py", "pyi", "pyw")
        add(.rust, "rs")
        add(.go, "go")
        add(.java, "java")
        add(.kotlin, "kt", "kts")
        add(.c, "c", "h")
        add(.cpp, "cc", "cpp", "cxx", "hpp", "hh", "hxx", "ino")
        add(.objectiveC, "m", "mm")
        add(.cSharp, "cs")
        add(.php, "php")
        add(.ruby, "rb", "rake", "gemspec")
        add(.dart, "dart")
        add(.scala, "scala", "sc")
        add(.groovy, "groovy", "gradle")
        add(.lua, "lua")
        add(.shell, "sh", "bash", "zsh", "fish", "command")
        add(.sql, "sql", "psql")
        add(.json, "json", "jsonc", "json5", "geojson", "webmanifest")
        add(.yaml, "yaml", "yml")
        add(.toml, "toml")
        add(.ini, "ini", "cfg", "conf", "properties", "editorconfig")
        add(.css, "css", "scss", "sass", "less")
        add(.html, "html", "htm", "xhtml", "vue", "svelte", "astro", "erb", "ejs", "hbs")
        add(.xml, "xml", "svg", "plist", "xsd", "xsl", "storyboard", "xib", "csproj", "entitlements")
        add(.markdown, "md", "markdown", "mdx")
        add(.protobuf, "proto")
        add(.graphQL, "graphql", "gql")
        add(.terraform, "tf", "tfvars", "hcl")
        return map
    }()

    /// The spans of `text` to colour, in order, not overlapping.
    func spans(in text: String) -> [SyntaxSpan] {
        let units = Array(text.utf16)
        var out: [SyntaxSpan] = []
        out.reserveCapacity(units.count / 6)
        switch family {
        case .code(let grammar): CodeScanner(units, grammar).scan(0..<units.count, into: &out)
        case .markup: MarkupScanner(units: units).scan(into: &out)
        case .markdown: MarkdownScanner(units: units).scan(into: &out)
        }
        return out
    }
}

// MARK: - The languages

private nonisolated extension CodeLanguage {
    static let cKeywords: Set<String> = [
        "auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern", "for", "goto",
        "if", "inline", "register", "restrict", "return", "sizeof", "static", "struct", "switch", "typedef",
        "union", "volatile", "while",
    ]
    static let cTypes: Set<String> = [
        "char", "double", "float", "int", "long", "short", "signed", "unsigned", "void", "bool", "size_t",
        "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t",
    ]
    static let jsKeywords: Set<String> = [
        "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete",
        "do", "else", "export", "extends", "finally", "for", "from", "function", "if", "import", "in", "instanceof",
        "let", "new", "of", "return", "static", "super", "switch", "this", "throw", "try", "typeof", "var", "void",
        "while", "with", "yield", "get", "set", "as",
    ]
    static let jsConstants: Set<String> = ["true", "false", "null", "undefined", "NaN", "Infinity"]

    static let swift = CodeLanguage(name: "Swift", family: .code(Grammar(
        keywords: [
            "actor", "associatedtype", "async", "await", "break", "case", "catch", "class", "continue", "default",
            "defer", "deinit", "do", "else", "enum", "extension", "fallthrough", "fileprivate", "final", "for",
            "func", "guard", "if", "import", "in", "init", "inout", "internal", "is", "let", "lazy", "mutating",
            "nonisolated", "open", "operator", "override", "private", "protocol", "public", "repeat", "rethrows",
            "return", "self", "Self", "some", "any", "static", "struct", "subscript", "super", "switch", "throw",
            "throws", "try", "typealias", "var", "weak", "unowned", "where", "while", "as", "convenience",
            "required", "get", "set", "willSet", "didSet", "consuming", "borrowing", "sending",
        ],
        constants: ["true", "false", "nil"],
        strings: [.init("\"\"\"", multiline: true), .init("\"")],
        decorator: "@", directive: "#")))

    static let javaScript = CodeLanguage(name: "JavaScript", family: .code(Grammar(
        keywords: jsKeywords, constants: jsConstants,
        strings: [.init("\""), .init("'"), .init("`", multiline: true)], decorator: "@", identifierStart: "$")))

    static let typeScript = CodeLanguage(name: "TypeScript", family: .code(Grammar(
        keywords: jsKeywords.union([
            "interface", "type", "enum", "implements", "namespace", "declare", "abstract", "readonly", "private",
            "protected", "public", "keyof", "satisfies", "infer", "is", "asserts", "override",
        ]),
        constants: jsConstants,
        types: ["string", "number", "boolean", "any", "unknown", "never", "void", "object", "bigint", "symbol"],
        strings: [.init("\""), .init("'"), .init("`", multiline: true)], decorator: "@", identifierStart: "$")))

    static let python = CodeLanguage(name: "Python", family: .code(Grammar(
        keywords: [
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
            "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not",
            "or", "pass", "raise", "return", "try", "while", "with", "yield", "match", "case", "self", "cls",
        ],
        constants: ["True", "False", "None"],
        types: ["int", "float", "str", "bytes", "bool", "list", "dict", "set", "tuple", "object", "type"],
        lineComments: ["#"], blockComments: [],
        strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
        decorator: "@")))

    static let rust = CodeLanguage(name: "Rust", family: .code(Grammar(
        keywords: [
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "fn",
            "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return",
            "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use", "where", "while",
        ],
        constants: ["true", "false", "None", "Some", "Ok", "Err"],
        types: [
            "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64",
            "bool", "char", "str",
        ],
        strings: [.init("\"", multiline: true)], decorator: "#", macros: true)))

    static let go = CodeLanguage(name: "Go", family: .code(Grammar(
        keywords: [
            "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for", "func",
            "go", "goto", "if", "import", "interface", "map", "package", "range", "return", "select", "struct",
            "switch", "type", "var",
        ],
        constants: ["true", "false", "nil", "iota"],
        types: [
            "bool", "byte", "complex64", "complex128", "error", "float32", "float64", "int", "int8", "int16",
            "int32", "int64", "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64", "uintptr", "any",
        ],
        strings: [.init("\""), .init("'"), .init("`", multiline: true, escapes: false)])))

    static let javaLike: Set<String> = [
        "abstract", "assert", "break", "case", "catch", "class", "continue", "default", "do", "else", "enum",
        "extends", "final", "finally", "for", "if", "implements", "import", "instanceof", "interface", "native",
        "new", "package", "private", "protected", "public", "return", "static", "super", "switch",
        "synchronized", "this", "throw", "throws", "try", "var", "volatile", "while", "record", "sealed", "yield",
    ]

    static let java = CodeLanguage(name: "Java", family: .code(Grammar(
        keywords: javaLike, constants: ["true", "false", "null"],
        types: ["boolean", "byte", "char", "double", "float", "int", "long", "short", "void"],
        strings: [.init("\"\"\"", multiline: true), .init("\""), .init("'")], decorator: "@")))

    static let kotlin = CodeLanguage(name: "Kotlin", family: .code(Grammar(
        keywords: [
            "as", "break", "class", "continue", "do", "else", "for", "fun", "if", "in", "interface", "is", "object",
            "package", "return", "super", "this", "throw", "try", "typealias", "val", "var", "when", "while", "by",
            "catch", "constructor", "companion", "data", "enum", "final", "finally", "import", "init", "internal",
            "lateinit", "open", "override", "private", "protected", "public", "sealed", "suspend", "inline",
        ],
        constants: ["true", "false", "null"],
        strings: [.init("\"\"\"", multiline: true), .init("\""), .init("'")], decorator: "@")))

    static let c = CodeLanguage(name: "C", family: .code(Grammar(
        keywords: cKeywords, constants: ["true", "false", "NULL"], types: cTypes,
        strings: [.init("\""), .init("'")], directive: "#")))

    static let cpp = CodeLanguage(name: "C++", family: .code(Grammar(
        keywords: cKeywords.union([
            "class", "namespace", "template", "typename", "public", "private", "protected", "virtual", "override",
            "new", "delete", "this", "using", "try", "catch", "throw", "constexpr", "noexcept", "operator",
            "friend", "explicit", "mutable", "nullptr", "co_await", "co_return", "co_yield", "concept", "requires",
        ]),
        constants: ["true", "false", "nullptr", "NULL"], types: cTypes.union(["auto", "string", "vector"]),
        strings: [.init("\""), .init("'")], directive: "#")))

    static let objectiveC = CodeLanguage(name: "Objective-C", family: .code(Grammar(
        keywords: cKeywords.union(["self", "super", "id", "nil", "YES", "NO", "in"]),
        constants: ["YES", "NO", "nil", "NULL", "true", "false"], types: cTypes,
        strings: [.init("\""), .init("'")], decorator: "@", directive: "#")))

    static let cSharp = CodeLanguage(name: "C#", family: .code(Grammar(
        keywords: javaLike.union([
            "namespace", "using", "async", "await", "readonly", "ref", "out", "params", "override", "virtual",
            "struct", "get", "set", "init", "is", "as", "base", "lock", "event", "delegate", "internal", "where",
        ]),
        constants: ["true", "false", "null"],
        types: ["bool", "byte", "char", "decimal", "double", "float", "int", "long", "object", "string", "void"],
        strings: [.init("\""), .init("'")], directive: "#")))

    static let php = CodeLanguage(name: "PHP", family: .code(Grammar(
        keywords: [
            "abstract", "and", "as", "break", "case", "catch", "class", "clone", "const", "continue", "declare",
            "default", "do", "echo", "else", "elseif", "enum", "extends", "final", "finally", "fn", "for",
            "foreach", "function", "global", "if", "implements", "include", "instanceof", "interface", "match",
            "namespace", "new", "or", "private", "protected", "public", "readonly", "require", "return", "static",
            "switch", "throw", "trait", "try", "use", "while", "yield",
        ],
        constants: ["true", "false", "null", "TRUE", "FALSE", "NULL"],
        lineComments: ["//", "#"], strings: [.init("\""), .init("'")], variable: "$")))

    static let ruby = CodeLanguage(name: "Ruby", family: .code(Grammar(
        keywords: [
            "alias", "and", "begin", "break", "case", "class", "def", "defined?", "do", "else", "elsif", "end",
            "ensure", "for", "if", "in", "module", "next", "not", "or", "redo", "rescue", "retry", "return",
            "self", "super", "then", "undef", "unless", "until", "when", "while", "yield", "require", "attr_reader",
            "attr_accessor", "private", "puts",
        ],
        constants: ["true", "false", "nil"],
        lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "@")))

    static let dart = CodeLanguage(name: "Dart", family: .code(Grammar(
        keywords: javaLike.union(["async", "await", "late", "required", "mixin", "with", "factory", "get", "set"]),
        constants: ["true", "false", "null"], types: ["int", "double", "num", "bool", "void", "dynamic"],
        strings: [.init("'''", multiline: true), .init("\"\"\"", multiline: true), .init("\""), .init("'")],
        decorator: "@")))

    static let scala = CodeLanguage(name: "Scala", family: .code(Grammar(
        keywords: [
            "abstract", "case", "catch", "class", "def", "do", "else", "extends", "final", "finally", "for", "if",
            "implicit", "import", "lazy", "match", "new", "object", "override", "package", "private", "protected",
            "return", "sealed", "super", "this", "throw", "trait", "try", "type", "val", "var", "while", "with",
            "yield", "given", "using", "enum", "then",
        ],
        constants: ["true", "false", "null"],
        strings: [.init("\"\"\"", multiline: true), .init("\"")], decorator: "@")))

    static let groovy = CodeLanguage(name: "Groovy", family: .code(Grammar(
        keywords: javaLike.union(["def", "in", "as", "trait"]), constants: ["true", "false", "null"],
        strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
        decorator: "@")))

    static let lua = CodeLanguage(name: "Lua", family: .code(Grammar(
        keywords: [
            "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local", "not",
            "or", "repeat", "return", "then", "until", "while",
        ],
        constants: ["true", "false", "nil"],
        lineComments: ["--"], blockComments: [("--[[", "]]")], strings: [.init("\""), .init("'")])))

    static let shell = CodeLanguage(name: "Shell", family: .code(Grammar(
        keywords: [
            "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "case", "esac", "while", "until",
            "function", "return", "export", "local", "readonly", "set", "unset", "source", "exit", "shift",
            "trap", "eval", "exec", "declare", "echo", "cd",
        ],
        constants: ["true", "false"],
        lineComments: ["#"], blockComments: [], strings: [.init("\"", multiline: true), .init("'", multiline: true, escapes: false)],
        variable: "$", callsAreFunctions: false, identifierExtra: "-")))

    static let make = CodeLanguage(name: "Makefile", family: .code(Grammar(
        keywords: ["ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "define", "endef", "export"],
        lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "$",
        callsAreFunctions: false, keySeparators: [":"], identifierExtra: "-.")))

    static let dockerfile = CodeLanguage(name: "Dockerfile", family: .code(Grammar(
        keywords: [
            "FROM", "RUN", "CMD", "LABEL", "EXPOSE", "ENV", "ADD", "COPY", "ENTRYPOINT", "VOLUME", "USER",
            "WORKDIR", "ARG", "ONBUILD", "STOPSIGNAL", "HEALTHCHECK", "SHELL", "AS", "as",
        ],
        lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "$",
        callsAreFunctions: false, capitalizedAreTypes: false)))

    static let ignoreFile = CodeLanguage(name: "Ignore file", family: .code(Grammar(
        lineComments: ["#"], blockComments: [], strings: [], numbers: false, callsAreFunctions: false,
        capitalizedAreTypes: false)))

    static let sql = CodeLanguage(name: "SQL", family: .code(Grammar(
        keywords: [
            "select", "from", "where", "and", "or", "not", "in", "is", "null", "as", "on", "join", "left", "right",
            "inner", "outer", "full", "cross", "group", "by", "order", "having", "limit", "offset", "insert",
            "into", "values", "update", "set", "delete", "create", "table", "index", "view", "drop", "alter",
            "add", "column", "primary", "key", "foreign", "references", "unique", "default", "check",
            "constraint", "if", "exists", "case", "when", "then", "else", "end", "distinct", "union", "all",
            "returning", "with", "begin", "commit", "rollback", "grant", "revoke", "function", "returns",
            "language", "trigger", "for", "each", "row", "execute", "procedure", "cascade", "using", "asc",
            "desc", "like", "between", "over", "partition", "coalesce", "count", "sum", "min", "max", "now",
        ],
        constants: ["true", "false"],
        types: [
            "int", "integer", "bigint", "smallint", "text", "varchar", "char", "boolean", "bool", "uuid",
            "timestamp", "timestamptz", "date", "time", "jsonb", "json", "numeric", "decimal", "real", "serial",
            "bigserial", "bytea", "interval",
        ],
        lineComments: ["--"], strings: [.init("'"), .init("\"")], caseInsensitive: true,
        capitalizedAreTypes: false)))

    static let json = CodeLanguage(name: "JSON", family: .code(Grammar(
        constants: ["true", "false", "null"], strings: [.init("\"")], callsAreFunctions: false,
        capitalizedAreTypes: false, keySeparators: [":"])))

    static let yaml = CodeLanguage(name: "YAML", family: .code(Grammar(
        constants: ["true", "false", "null", "yes", "no", "on", "off", "True", "False", "Null", "~"],
        lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], decorator: "&",
        callsAreFunctions: false, capitalizedAreTypes: false, keySeparators: [":"], identifierExtra: "-./")))

    static let toml = CodeLanguage(name: "TOML", family: .code(Grammar(
        constants: ["true", "false"], lineComments: ["#"], blockComments: [],
        strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
        callsAreFunctions: false, capitalizedAreTypes: false, keySeparators: ["="], identifierExtra: "-.")))

    static let ini = CodeLanguage(name: "Config", family: .code(Grammar(
        constants: ["true", "false", "yes", "no", "on", "off"], lineComments: ["#", ";"], blockComments: [],
        strings: [.init("\""), .init("'")], callsAreFunctions: false, capitalizedAreTypes: false,
        keySeparators: ["=", ":"], identifierExtra: "-.")))

    static let css = CodeLanguage(name: "CSS", family: .code(cssGrammar))

    static let cssGrammar = Grammar(
        keywords: ["important", "and", "not", "only", "from", "to"],
        constants: ["none", "auto", "inherit", "initial", "unset", "transparent", "currentColor"],
        lineComments: [], strings: [.init("\""), .init("'")], decorator: "@", callsAreFunctions: true,
        capitalizedAreTypes: false, keySeparators: [":"], identifierExtra: "-", unitsAfterNumbers: true)

    static let protobuf = CodeLanguage(name: "Protocol Buffers", family: .code(Grammar(
        keywords: [
            "syntax", "package", "import", "option", "message", "enum", "service", "rpc", "returns", "repeated",
            "optional", "required", "oneof", "map", "reserved", "stream",
        ],
        constants: ["true", "false"],
        types: [
            "double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32", "fixed64",
            "bool", "string", "bytes",
        ],
        strings: [.init("\""), .init("'")])))

    static let graphQL = CodeLanguage(name: "GraphQL", family: .code(Grammar(
        keywords: [
            "query", "mutation", "subscription", "fragment", "on", "type", "interface", "union", "enum", "input",
            "scalar", "schema", "extend", "implements", "directive",
        ],
        constants: ["true", "false", "null"], lineComments: ["#"], blockComments: [],
        strings: [.init("\"\"\"", multiline: true), .init("\"")], decorator: "@", variable: "$")))

    static let terraform = CodeLanguage(name: "Terraform", family: .code(Grammar(
        keywords: [
            "resource", "data", "variable", "output", "module", "provider", "terraform", "locals", "for_each",
            "count", "depends_on", "lifecycle", "dynamic", "for", "in", "if",
        ],
        constants: ["true", "false", "null"], lineComments: ["#", "//"],
        strings: [.init("\"")], keySeparators: ["="], identifierExtra: "-")))

    static let html = CodeLanguage(name: "HTML", family: .markup)
    static let xml = CodeLanguage(name: "XML", family: .markup)
    static let markdown = CodeLanguage(name: "Markdown", family: .markdown)
}

// MARK: - Grammar

/// How a C-like, script or data language reads: enough to find its
/// comments, strings, numbers and words.
fileprivate nonisolated struct Grammar: Sendable, Hashable {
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

// MARK: - Characters

private nonisolated enum U {
    static let newline: UInt16 = 0x0A
    static let space: UInt16 = 0x20
    static let tab: UInt16 = 0x09
    static let backslash: UInt16 = 0x5C
    static let openParen: UInt16 = 0x28
    static let dot: UInt16 = 0x2E
    static let bang: UInt16 = 0x21
    static let underscore: UInt16 = 0x5F
    static let lt: UInt16 = 0x3C
    static let gt: UInt16 = 0x3E
    static let slash: UInt16 = 0x2F
    static let eq: UInt16 = 0x3D
    static let amp: UInt16 = 0x26
    static let semicolon: UInt16 = 0x3B
    static let quote: UInt16 = 0x22
    static let apostrophe: UInt16 = 0x27
    static let hash: UInt16 = 0x23
    static let backtick: UInt16 = 0x60
    static let star: UInt16 = 0x2A
    static let openBracket: UInt16 = 0x5B
    static let closeBracket: UInt16 = 0x5D

    static func isLetter(_ c: UInt16) -> Bool { (c | 0x20) >= 0x61 && (c | 0x20) <= 0x7A }
    static func isDigit(_ c: UInt16) -> Bool { c >= 0x30 && c <= 0x39 }
    static func isUpper(_ c: UInt16) -> Bool { c >= 0x41 && c <= 0x5A }
    /// Letters beyond ASCII count as letters, so a name in any script is one word.
    static func isWordStart(_ c: UInt16) -> Bool { isLetter(c) || c == underscore || c >= 0x80 }
    static func isWord(_ c: UInt16) -> Bool { isWordStart(c) || isDigit(c) }
    static func isBlank(_ c: UInt16) -> Bool { c == space || c == tab }
}

private nonisolated extension Array where Element == UInt16 {
    func has(_ needle: [UInt16], at i: Int) -> Bool {
        guard i + needle.count <= count else { return false }
        for k in 0..<needle.count where self[i + k] != needle[k] { return false }
        return true
    }

    /// The index of `needle` at or after `i`, or nil.
    func find(_ needle: [UInt16], from i: Int, before end: Int) -> Int? {
        guard let first = needle.first else { return nil }
        var j = i
        while j + needle.count <= end {
            if self[j] == first && has(needle, at: j) { return j }
            j += 1
        }
        return nil
    }

    /// The index of the end of the line `i` is on (its newline, or `end`).
    func lineEnd(from i: Int, before end: Int) -> Int {
        var j = i
        while j < end && self[j] != U.newline { j += 1 }
        return j
    }

    /// The first index at or after `i` that is not a space or a tab.
    func skipBlanks(from i: Int, before end: Int) -> Int {
        var j = i
        while j < end && U.isBlank(self[j]) { j += 1 }
        return j
    }
}

// MARK: - Code

private nonisolated struct CodeScanner {
    let units: [UInt16]
    let grammar: Grammar

    init(_ units: [UInt16], _ grammar: Grammar) {
        self.units = units
        self.grammar = grammar
    }

    func scan(_ range: Range<Int>, into out: inout [SyntaxSpan]) {
        var i = range.lowerBound
        let end = range.upperBound
        /// Only blanks since the line began: a directive may start here.
        var lineStart = true
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let c = units[i]
            if c == U.newline { lineStart = true; i += 1; continue }
            if U.isBlank(c) { i += 1; continue }
            let atLineStart = lineStart
            lineStart = false

            if let directive = grammar.directive, c == directive, atLineStart,
               i + 1 < end, U.isLetter(units[i + 1]) {
                let stop = units.lineEnd(from: i, before: end)
                emit(i, stop, .meta)
                i = stop
                continue
            }
            if let comment = grammar.blockComments.first(where: { units.has($0.open, at: i) }) {
                let close = units.find(comment.close, from: i + comment.open.count, before: end)
                let stop = close.map { $0 + comment.close.count } ?? end
                emit(i, stop, .comment)
                i = stop
                continue
            }
            if grammar.lineComments.contains(where: { units.has($0, at: i) }) {
                let stop = units.lineEnd(from: i, before: end)
                emit(i, stop, .comment)
                i = stop
                continue
            }
            if let rule = grammar.strings.first(where: { units.has($0.open, at: i) }) {
                let stop = stringEnd(rule, from: i + rule.open.count, before: end)
                emit(i, stop, isKey(after: stop, before: end) ? .property : .string)
                i = stop
                continue
            }
            if grammar.numbers, U.isDigit(c) || (c == U.dot && i + 1 < end && U.isDigit(units[i + 1])) {
                let stop = numberEnd(from: i, before: end)
                emit(i, stop, .number)
                i = stop
                continue
            }
            if c == grammar.decorator || c == grammar.variable,
               i + 1 < end, U.isWordStart(units[i + 1]) || units[i + 1] == U.openBracket || units[i + 1] == 0x7B {
                var stop = i + 1
                if units[stop] == U.openBracket {
                    // `#[derive(Debug)]`: to the bracket that closes it.
                    var depth = 0
                    while stop < end && units[stop] != U.newline {
                        if units[stop] == U.openBracket { depth += 1 }
                        if units[stop] == U.closeBracket { depth -= 1; if depth == 0 { stop += 1; break } }
                        stop += 1
                    }
                } else if units[stop] == 0x7B {
                    // `${name}`.
                    while stop < end && units[stop] != 0x7D && units[stop] != U.newline { stop += 1 }
                    if stop < end && units[stop] == 0x7D { stop += 1 }
                } else {
                    stop = wordEnd(from: stop, before: end)
                }
                emit(i, stop, .meta)
                i = stop
                continue
            }
            if U.isWordStart(c) || grammar.identifierStart.contains(c) {
                let stop = wordEnd(from: i + 1, before: end)
                if let kind = wordKind(from: i, to: stop, before: end, atLineStart: atLineStart) {
                    emit(i, stop, kind)
                }
                i = stop
                continue
            }
            i += 1
        }
    }

    private func stringEnd(_ rule: Grammar.StringRule, from start: Int, before end: Int) -> Int {
        var j = start
        while j < end {
            let c = units[j]
            if rule.escapes && c == U.backslash { j += 2; continue }
            if c == U.newline && !rule.multiline { return j }
            if units.has(rule.close, at: j) { return j + rule.close.count }
            j += 1
        }
        return end
    }

    private func numberEnd(from start: Int, before end: Int) -> Int {
        var j = start + 1
        while j < end {
            let c = units[j]
            let previous = units[j - 1]
            if U.isWord(c) && c < 0x80 { j += 1; continue }
            if c == U.dot, j + 1 < end, U.isDigit(units[j + 1]) { j += 1; continue }
            // `1e-9`.
            if (c == 0x2D || c == 0x2B), previous | 0x20 == 0x65, !units[start..<j].contains(0x78) { j += 1; continue }
            if grammar.unitsAfterNumbers && c == 0x25 { j += 1; continue }
            break
        }
        return j
    }

    private func wordEnd(from start: Int, before end: Int) -> Int {
        var j = start
        while j < end, U.isWord(units[j]) || grammar.identifierExtra.contains(units[j]) || grammar.identifierStart.contains(units[j]) {
            j += 1
        }
        // A word does not end in an extra: `a-` in `a-b` is `a-b`, `key.` is `key`.
        while j > start, grammar.identifierExtra.contains(units[j - 1]) { j -= 1 }
        return j
    }

    /// The next thing after `i`, past blanks, is a key separator.
    private func isKey(after i: Int, before end: Int) -> Bool {
        guard !grammar.keySeparators.isEmpty else { return false }
        let j = units.skipBlanks(from: i, before: end)
        guard j < end, grammar.keySeparators.contains(units[j]) else { return false }
        // `a::b` (a path) and `a := b` are not keys; `http://` is not a key.
        if j + 1 < end, units[j + 1] == units[j] || units[j + 1] == U.slash || units[j + 1] == U.eq { return false }
        return true
    }

    private func wordKind(from start: Int, to stop: Int, before end: Int, atLineStart: Bool) -> SyntaxKind? {
        let word = String(decoding: units[start..<stop], as: UTF16.self)
        let key = grammar.caseInsensitive ? word.lowercased() : word
        if grammar.constants.contains(word) { return .constant }
        if grammar.keywords.contains(key) {
            // `type:` in JSON-ish data or a YAML key named like a keyword.
            return isKey(after: stop, before: end) ? .property : .keyword
        }
        if isKey(after: stop, before: end) { return .property }
        if grammar.types.contains(key) { return .type }
        let next = units.skipBlanks(from: stop, before: end)
        if grammar.macros, next < end, units[next] == U.bang, next + 1 < end, units[next + 1] != U.eq {
            return .function
        }
        if grammar.callsAreFunctions, next < end, units[next] == U.openParen { return .function }
        if grammar.capitalizedAreTypes, U.isUpper(units[start]), stop - start > 1,
           units[start..<stop].contains(where: { $0 >= 0x61 && $0 <= 0x7A }) {
            return .type
        }
        return nil
    }
}

// MARK: - HTML and XML

private nonisolated struct MarkupScanner {
    let units: [UInt16]

    private static let commentOpen = Array("<!--".utf16)
    private static let commentClose = Array("-->".utf16)
    private static let cdataOpen = Array("<![CDATA[".utf16)
    private static let cdataClose = Array("]]>".utf16)

    func scan(into out: inout [SyntaxSpan]) {
        let end = units.count
        var i = 0
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let c = units[i]
            if c == U.lt {
                if units.has(Self.commentOpen, at: i) {
                    let stop = units.find(Self.commentClose, from: i + 4, before: end).map { $0 + 3 } ?? end
                    emit(i, stop, .comment)
                    i = stop
                    continue
                }
                if units.has(Self.cdataOpen, at: i) {
                    let stop = units.find(Self.cdataClose, from: i + 9, before: end).map { $0 + 3 } ?? end
                    emit(i, stop, .string)
                    i = stop
                    continue
                }
                if i + 1 < end, units[i + 1] == U.bang || units[i + 1] == 0x3F {
                    // `<!DOCTYPE html>`, `<?xml …?>`.
                    let stop = (units.find([U.gt], from: i, before: end) ?? end - 1) + 1
                    emit(i, min(stop, end), .meta)
                    i = min(stop, end)
                    continue
                }
                if let (stop, name) = tag(at: i, into: &out) {
                    i = stop
                    // A script or a style is code in another language.
                    if let embedded = Self.embedded[name.lowercased()] {
                        let close = Array("</\(name)".utf16)
                        let codeEnd = findInsensitive(close, from: i) ?? end
                        if case .code(let grammar) = embedded.family {
                            CodeScanner(units, grammar).scan(i..<codeEnd, into: &out)
                        }
                        i = codeEnd
                    }
                    continue
                }
            }
            if c == U.amp {
                // `&amp;`, `&#160;`.
                var j = i + 1
                while j < end, j - i < 32, U.isWord(units[j]) || units[j] == U.hash { j += 1 }
                if j < end, j > i + 1, units[j] == U.semicolon {
                    emit(i, j + 1, .constant)
                    i = j + 1
                    continue
                }
            }
            i += 1
        }
    }

    private static let embedded: [String: CodeLanguage] = ["script": .javaScript, "style": .css]

    /// A tag starting at `i` (`<a href="…">`, `</p>`): its spans, the index
    /// after it and its name; nil when `<` does not start a tag.
    private func tag(at i: Int, into out: inout [SyntaxSpan]) -> (Int, String)? {
        let end = units.count
        var j = i + 1
        if j < end && units[j] == U.slash { j += 1 }
        guard j < end, U.isLetter(units[j]) else { return nil }
        let nameStart = j
        while j < end, U.isWord(units[j]) || units[j] == 0x2D || units[j] == 0x3A || units[j] == U.dot { j += 1 }
        let name = String(decoding: units[nameStart..<j], as: UTF16.self)
        let closing = units[i + 1] == U.slash
        out.append(SyntaxSpan(location: nameStart, length: j - nameStart, kind: .tag))
        // Attributes, to the `>`.
        while j < end, units[j] != U.gt {
            let c = units[j]
            if c == U.quote || c == U.apostrophe {
                let close = units.find([c], from: j + 1, before: end) ?? (end - 1)
                out.append(SyntaxSpan(location: j, length: close + 1 - j, kind: .string))
                j = close + 1
                continue
            }
            if U.isWordStart(c) || c == 0x3A || c == 0x40 {
                let start = j
                while j < end, U.isWord(units[j]) || units[j] == 0x2D || units[j] == 0x3A || units[j] == U.dot || units[j] == 0x40 { j += 1 }
                out.append(SyntaxSpan(location: start, length: j - start, kind: .property))
                continue
            }
            if c == U.lt { return (j, closing ? "" : name) }
            j += 1
        }
        let stop = min(j + 1, end)
        // A self-closing `<script />` holds no code.
        let selfClosing = j > 0 && j < end && units[j - 1] == U.slash
        return (stop, closing || selfClosing ? "" : name)
    }

    private func findInsensitive(_ needle: [UInt16], from i: Int) -> Int? {
        let end = units.count
        var j = i
        while j + needle.count <= end {
            var match = true
            for k in 0..<needle.count where units[j + k] | 0x20 != needle[k] | 0x20 {
                match = false
                break
            }
            if match { return j }
            j += 1
        }
        return nil
    }
}

// MARK: - Markdown

private nonisolated struct MarkdownScanner {
    let units: [UInt16]

    func scan(into out: inout [SyntaxSpan]) {
        let end = units.count
        var i = 0
        var fence: [UInt16]?
        func emit(_ from: Int, _ to: Int, _ kind: SyntaxKind) {
            if to > from { out.append(SyntaxSpan(location: from, length: to - from, kind: kind)) }
        }
        while i < end {
            let lineEnd = units.lineEnd(from: i, before: end)
            let first = units.skipBlanks(from: i, before: lineEnd)
            let line = Array(units[first..<lineEnd])
            if let open = fence {
                emit(i, lineEnd, line.starts(with: open) ? .meta : .string)
                if line.starts(with: open) { fence = nil }
            } else if line.starts(with: Array("```".utf16)) || line.starts(with: Array("~~~".utf16)) {
                fence = Array(line.prefix(3))
                emit(i, lineEnd, .meta)
            } else if line.first == U.hash {
                emit(first, lineEnd, .keyword)
            } else if line.first == U.gt {
                emit(first, lineEnd, .comment)
            } else {
                if let marker = line.first, marker == 0x2D || marker == U.star || marker == 0x2B,
                   line.count > 1, line[1] == U.space {
                    emit(first, first + 1, .meta)
                }
                inline(from: first, to: lineEnd, into: &out)
            }
            i = lineEnd + 1
        }
    }

    /// `code`, and a link's address.
    private func inline(from start: Int, to end: Int, into out: inout [SyntaxSpan]) {
        var j = start
        while j < end {
            let c = units[j]
            if c == U.backtick, let close = units.find([U.backtick], from: j + 1, before: end) {
                out.append(SyntaxSpan(location: j, length: close + 1 - j, kind: .string))
                j = close + 1
                continue
            }
            if c == U.closeBracket, j + 1 < end, units[j + 1] == U.openParen,
               let close = units.find([0x29], from: j + 2, before: end) {
                out.append(SyntaxSpan(location: j + 1, length: close + 1 - (j + 1), kind: .function))
                j = close + 1
                continue
            }
            j += 1
        }
    }
}
