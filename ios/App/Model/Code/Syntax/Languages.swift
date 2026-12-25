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
    let family: Family

    enum Family: Sendable, Hashable {
        case code(Grammar)
        case markup
        case markdown
    }

    init(name: String, family: Family) {
        self.name = name
        self.family = family
    }

    init(name: String, code grammar: Grammar) {
        self.init(name: name, family: .code(grammar))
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

nonisolated extension CodeLanguage {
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

    static let swift = CodeLanguage(
        name: "Swift",
        code: Grammar(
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
            decorator: "@", directive: "#"))

    static let javaScript = CodeLanguage(
        name: "JavaScript",
        code: Grammar(
            keywords: jsKeywords, constants: jsConstants,
            strings: [.init("\""), .init("'"), .init("`", multiline: true)], decorator: "@", identifierStart: "$"))

    static let typeScript = CodeLanguage(
        name: "TypeScript",
        code: Grammar(
            keywords: jsKeywords.union([
                "interface", "type", "enum", "implements", "namespace", "declare", "abstract", "readonly", "private",
                "protected", "public", "keyof", "satisfies", "infer", "is", "asserts", "override",
            ]),
            constants: jsConstants,
            types: ["string", "number", "boolean", "any", "unknown", "never", "void", "object", "bigint", "symbol"],
            strings: [.init("\""), .init("'"), .init("`", multiline: true)], decorator: "@", identifierStart: "$"))

    static let python = CodeLanguage(
        name: "Python",
        code: Grammar(
            keywords: [
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else",
                "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not",
                "or", "pass", "raise", "return", "try", "while", "with", "yield", "match", "case", "self", "cls",
            ],
            constants: ["True", "False", "None"],
            types: ["int", "float", "str", "bytes", "bool", "list", "dict", "set", "tuple", "object", "type"],
            lineComments: ["#"], blockComments: [],
            strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
            decorator: "@"))

    static let rust = CodeLanguage(
        name: "Rust",
        code: Grammar(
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
            strings: [.init("\"", multiline: true)], decorator: "#", macros: true))

    static let go = CodeLanguage(
        name: "Go",
        code: Grammar(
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
            strings: [.init("\""), .init("'"), .init("`", multiline: true, escapes: false)]))

    static let javaLike: Set<String> = [
        "abstract", "assert", "break", "case", "catch", "class", "continue", "default", "do", "else", "enum",
        "extends", "final", "finally", "for", "if", "implements", "import", "instanceof", "interface", "native",
        "new", "package", "private", "protected", "public", "return", "static", "super", "switch",
        "synchronized", "this", "throw", "throws", "try", "var", "volatile", "while", "record", "sealed", "yield",
    ]

    static let java = CodeLanguage(
        name: "Java",
        code: Grammar(
            keywords: javaLike, constants: ["true", "false", "null"],
            types: ["boolean", "byte", "char", "double", "float", "int", "long", "short", "void"],
            strings: [.init("\"\"\"", multiline: true), .init("\""), .init("'")], decorator: "@"))

    static let kotlin = CodeLanguage(
        name: "Kotlin",
        code: Grammar(
            keywords: [
                "as", "break", "class", "continue", "do", "else", "for", "fun", "if", "in", "interface", "is", "object",
                "package", "return", "super", "this", "throw", "try", "typealias", "val", "var", "when", "while", "by",
                "catch", "constructor", "companion", "data", "enum", "final", "finally", "import", "init", "internal",
                "lateinit", "open", "override", "private", "protected", "public", "sealed", "suspend", "inline",
            ],
            constants: ["true", "false", "null"],
            strings: [.init("\"\"\"", multiline: true), .init("\""), .init("'")], decorator: "@"))

    static let c = CodeLanguage(
        name: "C",
        code: Grammar(
            keywords: cKeywords, constants: ["true", "false", "NULL"], types: cTypes,
            strings: [.init("\""), .init("'")], directive: "#"))

    static let cpp = CodeLanguage(
        name: "C++",
        code: Grammar(
            keywords: cKeywords.union([
                "class", "namespace", "template", "typename", "public", "private", "protected", "virtual", "override",
                "new", "delete", "this", "using", "try", "catch", "throw", "constexpr", "noexcept", "operator",
                "friend", "explicit", "mutable", "nullptr", "co_await", "co_return", "co_yield", "concept", "requires",
            ]),
            constants: ["true", "false", "nullptr", "NULL"], types: cTypes.union(["auto", "string", "vector"]),
            strings: [.init("\""), .init("'")], directive: "#"))

    static let objectiveC = CodeLanguage(
        name: "Objective-C",
        code: Grammar(
            keywords: cKeywords.union(["self", "super", "id", "nil", "YES", "NO", "in"]),
            constants: ["YES", "NO", "nil", "NULL", "true", "false"], types: cTypes,
            strings: [.init("\""), .init("'")], decorator: "@", directive: "#"))

    static let cSharp = CodeLanguage(
        name: "C#",
        code: Grammar(
            keywords: javaLike.union([
                "namespace", "using", "async", "await", "readonly", "ref", "out", "params", "override", "virtual",
                "struct", "get", "set", "init", "is", "as", "base", "lock", "event", "delegate", "internal", "where",
            ]),
            constants: ["true", "false", "null"],
            types: ["bool", "byte", "char", "decimal", "double", "float", "int", "long", "object", "string", "void"],
            strings: [.init("\""), .init("'")], directive: "#"))

    static let php = CodeLanguage(
        name: "PHP",
        code: Grammar(
            keywords: [
                "abstract", "and", "as", "break", "case", "catch", "class", "clone", "const", "continue", "declare",
                "default", "do", "echo", "else", "elseif", "enum", "extends", "final", "finally", "fn", "for",
                "foreach", "function", "global", "if", "implements", "include", "instanceof", "interface", "match",
                "namespace", "new", "or", "private", "protected", "public", "readonly", "require", "return", "static",
                "switch", "throw", "trait", "try", "use", "while", "yield",
            ],
            constants: ["true", "false", "null", "TRUE", "FALSE", "NULL"],
            lineComments: ["//", "#"], strings: [.init("\""), .init("'")], variable: "$"))

    static let ruby = CodeLanguage(
        name: "Ruby",
        code: Grammar(
            keywords: [
                "alias", "and", "begin", "break", "case", "class", "def", "defined?", "do", "else", "elsif", "end",
                "ensure", "for", "if", "in", "module", "next", "not", "or", "redo", "rescue", "retry", "return",
                "self", "super", "then", "undef", "unless", "until", "when", "while", "yield", "require", "attr_reader",
                "attr_accessor", "private", "puts",
            ],
            constants: ["true", "false", "nil"],
            lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "@"))

    static let dart = CodeLanguage(
        name: "Dart",
        code: Grammar(
            keywords: javaLike.union(["async", "await", "late", "required", "mixin", "with", "factory", "get", "set"]),
            constants: ["true", "false", "null"], types: ["int", "double", "num", "bool", "void", "dynamic"],
            strings: [.init("'''", multiline: true), .init("\"\"\"", multiline: true), .init("\""), .init("'")],
            decorator: "@"))

    static let scala = CodeLanguage(
        name: "Scala",
        code: Grammar(
            keywords: [
                "abstract", "case", "catch", "class", "def", "do", "else", "extends", "final", "finally", "for", "if",
                "implicit", "import", "lazy", "match", "new", "object", "override", "package", "private", "protected",
                "return", "sealed", "super", "this", "throw", "trait", "try", "type", "val", "var", "while", "with",
                "yield", "given", "using", "enum", "then",
            ],
            constants: ["true", "false", "null"],
            strings: [.init("\"\"\"", multiline: true), .init("\"")], decorator: "@"))

    static let groovy = CodeLanguage(
        name: "Groovy",
        code: Grammar(
            keywords: javaLike.union(["def", "in", "as", "trait"]), constants: ["true", "false", "null"],
            strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
            decorator: "@"))

    static let lua = CodeLanguage(
        name: "Lua",
        code: Grammar(
            keywords: [
                "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local", "not",
                "or", "repeat", "return", "then", "until", "while",
            ],
            constants: ["true", "false", "nil"],
            lineComments: ["--"], blockComments: [("--[[", "]]")], strings: [.init("\""), .init("'")]))

    static let shell = CodeLanguage(
        name: "Shell",
        code: Grammar(
            keywords: [
                "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "case", "esac", "while", "until",
                "function", "return", "export", "local", "readonly", "set", "unset", "source", "exit", "shift",
                "trap", "eval", "exec", "declare", "echo", "cd",
            ],
            constants: ["true", "false"],
            lineComments: ["#"], blockComments: [],
            strings: [.init("\"", multiline: true), .init("'", multiline: true, escapes: false)],
            variable: "$", callsAreFunctions: false, identifierExtra: "-"))

    static let make = CodeLanguage(
        name: "Makefile",
        code: Grammar(
            keywords: ["ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "define", "endef", "export"],
            lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "$",
            callsAreFunctions: false, keySeparators: [":"], identifierExtra: "-."))

    static let dockerfile = CodeLanguage(
        name: "Dockerfile",
        code: Grammar(
            keywords: [
                "FROM", "RUN", "CMD", "LABEL", "EXPOSE", "ENV", "ADD", "COPY", "ENTRYPOINT", "VOLUME", "USER",
                "WORKDIR", "ARG", "ONBUILD", "STOPSIGNAL", "HEALTHCHECK", "SHELL", "AS", "as",
            ],
            lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], variable: "$",
            callsAreFunctions: false, capitalizedAreTypes: false))

    static let ignoreFile = CodeLanguage(
        name: "Ignore file",
        code: Grammar(
            lineComments: ["#"], blockComments: [], strings: [], numbers: false, callsAreFunctions: false,
            capitalizedAreTypes: false))

    static let sql = CodeLanguage(
        name: "SQL",
        code: Grammar(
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
            capitalizedAreTypes: false))

    static let json = CodeLanguage(
        name: "JSON",
        code: Grammar(
            constants: ["true", "false", "null"], strings: [.init("\"")], callsAreFunctions: false,
            capitalizedAreTypes: false, keySeparators: [":"]))

    static let yaml = CodeLanguage(
        name: "YAML",
        code: Grammar(
            constants: ["true", "false", "null", "yes", "no", "on", "off", "True", "False", "Null", "~"],
            lineComments: ["#"], blockComments: [], strings: [.init("\""), .init("'")], decorator: "&",
            callsAreFunctions: false, capitalizedAreTypes: false, keySeparators: [":"], identifierExtra: "-./"))

    static let toml = CodeLanguage(
        name: "TOML",
        code: Grammar(
            constants: ["true", "false"], lineComments: ["#"], blockComments: [],
            strings: [.init("\"\"\"", multiline: true), .init("'''", multiline: true), .init("\""), .init("'")],
            callsAreFunctions: false, capitalizedAreTypes: false, keySeparators: ["="], identifierExtra: "-."))

    static let ini = CodeLanguage(
        name: "Config",
        code: Grammar(
            constants: ["true", "false", "yes", "no", "on", "off"], lineComments: ["#", ";"], blockComments: [],
            strings: [.init("\""), .init("'")], callsAreFunctions: false, capitalizedAreTypes: false,
            keySeparators: ["=", ":"], identifierExtra: "-."))

    static let css = CodeLanguage(name: "CSS", code: cssGrammar)

    static let cssGrammar = Grammar(
        keywords: ["important", "and", "not", "only", "from", "to"],
        constants: ["none", "auto", "inherit", "initial", "unset", "transparent", "currentColor"],
        lineComments: [], strings: [.init("\""), .init("'")], decorator: "@", callsAreFunctions: true,
        capitalizedAreTypes: false, keySeparators: [":"], identifierExtra: "-", unitsAfterNumbers: true)

    static let protobuf = CodeLanguage(
        name: "Protocol Buffers",
        code: Grammar(
            keywords: [
                "syntax", "package", "import", "option", "message", "enum", "service", "rpc", "returns", "repeated",
                "optional", "required", "oneof", "map", "reserved", "stream",
            ],
            constants: ["true", "false"],
            types: [
                "double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32", "fixed64",
                "bool", "string", "bytes",
            ],
            strings: [.init("\""), .init("'")]))

    static let graphQL = CodeLanguage(
        name: "GraphQL",
        code: Grammar(
            keywords: [
                "query", "mutation", "subscription", "fragment", "on", "type", "interface", "union", "enum", "input",
                "scalar", "schema", "extend", "implements", "directive",
            ],
            constants: ["true", "false", "null"], lineComments: ["#"], blockComments: [],
            strings: [.init("\"\"\"", multiline: true), .init("\"")], decorator: "@", variable: "$"))

    static let terraform = CodeLanguage(
        name: "Terraform",
        code: Grammar(
            keywords: [
                "resource", "data", "variable", "output", "module", "provider", "terraform", "locals", "for_each",
                "count", "depends_on", "lifecycle", "dynamic", "for", "in", "if",
            ],
            constants: ["true", "false", "null"], lineComments: ["#", "//"],
            strings: [.init("\"")], keySeparators: ["="], identifierExtra: "-"))

    static let html = CodeLanguage(name: "HTML", family: .markup)
    static let xml = CodeLanguage(name: "XML", family: .markup)
    static let markdown = CodeLanguage(name: "Markdown", family: .markdown)
}
