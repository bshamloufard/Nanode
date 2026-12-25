import Foundation

/// What a shell command is for, in words. Most of what an agent runs is a
/// small vocabulary (the tests, git, a package manager, looking around);
/// that is known here. For the rest the agent's own note is used when it
/// wrote one, and the command itself when it did not.
nonisolated enum ShellWords {
    static func read(_ command: String, note: String?) -> StepWords {
        let best = strongest(ShellReader.commands(in: command).compactMap(reading))
        if let best, !isVague(best) { return best }
        if let note, let said = noted(note) { return said }
        if let best { return best }
        let short = short(command)
        return StepWords(.command, "run", short.isEmpty ? "a command" : short)
    }

    /// It names the program that ran, not what it was run for ("Ran
    /// backfill.js"): the agent's note says more.
    private static func isVague(_ words: StepWords) -> Bool {
        words.kind == .command && (words.verb.base == "run" || words.verb.base == "query")
    }

    /// A command as it was typed, cut to what names it: "pnpm db:seed".
    static func short(_ command: String) -> String {
        let first = ShellReader.commands(in: command).first { !isSetup($0.words.first ?? "") }
        let words = unwrapped(first?.words ?? []).prefix(3).prefix { !$0.hasPrefix("-") }
        return StepWords.said(words.joined(separator: " "), limit: 40)
    }

    /// The agent's note ("Run auth tests") told as a step: its verb is
    /// put in the right tense, and one clause of it is enough.
    private static func noted(_ note: String) -> StepWords? {
        var words = note.split(whereSeparator: \.isWhitespace)
        guard let first = words.first, let verb = Verb.known(first), words.count > 1 else { return nil }
        words.removeFirst()
        // "Install deps and run the tests": the second verb would need its
        // own tense.
        if let and = words.indices.dropFirst().first(where: {
            ["and", "then", "&"].contains(words[$0].lowercased()) && $0 + 1 < words.endIndex
                && Verb.known(words[$0 + 1]) != nil
        }) {
            words = Array(words[..<and])
        }
        while let last = words.last, last.hasSuffix(",") || last.hasSuffix(".") {
            words[words.count - 1] = last.dropLast()
        }
        return StepWords(.command, verb, StepWords.said(words.joined(separator: " ")))
    }

    // MARK: Several commands on one line

    /// The one a line is run for. `cd api && pnpm install && pnpm test` is
    /// about the tests; of equals, the last is where it was going.
    private static func strongest(_ parts: [StepWords]) -> StepWords? {
        // `sleep 5 && curl …`: waiting is only for what comes after it.
        let parts = parts.count > 1 ? parts.filter { $0.verb.base != "wait" } : parts
        let checks = Set(parts.compactMap(\.check))
        let top = parts.map { weight($0.kind) }.max() ?? 0
        guard var best = parts.last(where: { weight($0.kind) == top }) else { return nil }
        if best.kind == .check, checks.count > 1 {
            return StepWords(.check, "run", "the checks", check: .several)
        }
        if best.verb.base == "push", parts.contains(where: { $0.verb.base == "commit" }) {
            best.verb = Verb(base: "commit and push", doing: "committing and pushing", did: "committed and pushed")
        }
        if best.kind == .read {
            let files = Set(parts.filter { $0.path != nil && $0.verb.base == "read" }.compactMap(\.path))
            if files.count > 1 { return StepWords(.read, "read", "\(files.count) files") }
        }
        return best
    }

    private static func weight(_ kind: StepKind) -> Int {
        switch kind {
        case .ship: 9
        case .check: 8
        case .create: 7
        case .edit: 6
        case .task: 5
        case .command, .screen, .note: 4
        case .web: 3
        case .read: 2
        case .search: 1
        }
    }

    // MARK: One command

    /// What a command is, when what matters is only that.
    private enum Purpose {
        case tests, types, lint, build, checks
        case install, format, server, migrate, seed, generate, database, deploy, clean

        var words: StepWords {
            switch self {
            case .tests: StepWords(.check, "run", "the tests", check: .tests)
            case .types: StepWords(.check, "check", "types", check: .types)
            case .lint: StepWords(.check, "lint", "the code", check: .lint)
            case .build: StepWords(.check, "build", "the project", check: .build)
            case .checks: StepWords(.check, "run", "the checks", check: .several)
            case .install: StepWords(.command, "install", "packages")
            case .format: StepWords(.command, "format", "the code")
            case .server: StepWords(.command, "start", "the dev server")
            case .migrate: StepWords(.command, "run", "the migrations")
            case .seed: StepWords(.command, "seed", "the database")
            case .generate: StepWords(.command, "generate", "code")
            case .database: StepWords(.command, "query", "the database")
            case .deploy: StepWords(.ship, "deploy")
            case .clean: StepWords(.command, "clean", "up")
            }
        }
    }

    /// Tools that are for one thing.
    private static let tools: [String: Purpose] = {
        var all: [String: Purpose] = [:]
        func add(_ purpose: Purpose, _ names: String) {
            for name in names.split(separator: " ") { all[String(name)] = purpose }
        }
        add(.tests, "vitest jest mocha ava pytest py.test unittest tox nox rspec phpunit pest ctest cypress karma")
        add(.types, "tsc vue-tsc tsgo mypy pyright basedpyright svelte-check")
        add(
            .lint,
            "eslint oxlint stylelint flake8 pylint golangci-lint swiftlint shellcheck rubocop hadolint actionlint ktlint"
        )
        add(.format, "black isort rustfmt gofmt goimports swiftformat")
        add(.build, "webpack rollup esbuild tsup ninja cmake")
        add(.server, "uvicorn gunicorn nodemon http-server")
        add(.database, "psql mysql sqlite3 redis-cli mongosh")
        add(.migrate, "alembic dbmate flyway goose knex")
        return all
    }()

    /// Tools that are for what their first argument says.
    private static let subcommands: [String: [String: Purpose]] = [
        "cargo": [
            "test": .tests, "nextest": .tests, "t": .tests, "check": .types, "clippy": .lint, "fmt": .format,
            "build": .build, "b": .build, "add": .install, "update": .install, "clean": .clean,
        ],
        "go": [
            "test": .tests, "vet": .lint, "build": .build, "install": .install, "get": .install, "mod": .install,
            "fmt": .format, "generate": .generate,
        ],
        "swift": ["test": .tests, "build": .build],
        "deno": ["test": .tests, "check": .types, "lint": .lint, "fmt": .format],
        "dotnet": ["test": .tests, "build": .build, "restore": .install],
        "mix": ["test": .tests, "compile": .build, "deps.get": .install, "format": .format],
        "playwright": ["test": .tests, "install": .install],
        "biome": ["check": .lint, "lint": .lint, "ci": .lint, "format": .format],
        "ruff": ["check": .lint, "format": .format],
        "next": ["build": .build, "dev": .server, "start": .server, "lint": .lint],
        "vite": ["build": .build, "dev": .server, "preview": .server],
        "prisma": ["migrate": .migrate, "db": .migrate, "generate": .generate, "validate": .types],
        "drizzle-kit": ["migrate": .migrate, "push": .migrate, "generate": .generate],
        "rails": ["test": .tests, "db:migrate": .migrate, "server": .server, "s": .server],
        "pip": ["install": .install], "pip3": ["install": .install],
        "uv": ["sync": .install, "add": .install, "pip": .install, "lock": .install],
        "poetry": ["install": .install, "add": .install], "bundle": ["install": .install],
        "apt-get": ["install": .install, "update": .install], "apt": ["install": .install, "update": .install],
        "apk": ["add": .install], "brew": ["install": .install], "gem": ["install": .install],
        "composer": ["install": .install, "require": .install, "test": .tests],
        "docker": ["build": .build], "docker-compose": ["up": .server],
        "vercel": ["deploy": .deploy, "--prod": .deploy], "fly": ["deploy": .deploy], "flyctl": ["deploy": .deploy],
        "railway": ["up": .deploy], "wrangler": ["deploy": .deploy, "dev": .server], "netlify": ["deploy": .deploy],
        "terraform": ["apply": .deploy, "validate": .lint, "fmt": .format],
    ]

    /// Commands that only set the stage for the next one.
    private static func isSetup(_ tool: String) -> Bool {
        [
            "cd", "export", "set", "source", ".", "unset", "ulimit", "umask", "trap", "pushd", "popd", "true", ":",
            "echo", "printf", "clear", "wait", "for", "while", "until", "if", "fi", "done", "case", "esac",
        ].contains(tool)
    }

    private static func reading(_ command: ShellReader.Command) -> StepWords? {
        let words = unwrapped(command.words)
        let tool = words.first.map(StepWords.name) ?? ""
        // `cat > limiter.ts <<EOF`, `echo … > .nvmrc`: a file is written.
        if let path = command.writes, ["", "cat", "echo", "printf"].contains(tool) {
            return StepWords(.create, "write", StepWords.name(path), path: path)
        }
        guard !tool.isEmpty, !isSetup(tool) else { return nil }
        let arguments = Array(words.dropFirst())
        let plain = arguments.filter { !$0.isEmpty && !$0.hasPrefix("-") }

        switch tool {
        case "git": return git(arguments)
        case "gh": return github(plain, arguments)
        case "npm", "pnpm", "yarn", "bun": return packages(tool, arguments)
        case "npx", "bunx", "pnpx", "uvx", "turbo", "nx", "lerna":
            let rest = arguments.drop { $0.hasPrefix("-") || $0 == "run" }
            return reading(.init(words: Array(rest))) ?? script(rest.first ?? tool)
        case "make", "just", "task", "rake":
            return script(plain.first ?? "build")
        case "gradle", "gradlew", "mvn", "mvnw", "xcodebuild", "bazel":
            let all = plain.joined(separator: " ").lowercased()
            return (all.contains("test") || all.contains("verify") ? Purpose.tests : .build).words

        case "cat", "head", "tail", "less", "bat", "nl", "wc", "jq", "awk", "file", "stat":
            // An awk or jq program is not a file.
            let files =
                tool == "jq" || tool == "awk" ? Array(plain.dropFirst()) : plain.filter { !$0.allSatisfy(\.isNumber) }
            return reads(files)
        case "sed", "perl":
            let edits = arguments.contains { $0.hasPrefix("-i") || $0 == "-pi" }
            let files = Array(plain.dropFirst())
            guard edits else { return reads(files) }
            guard let path = files.last else { return nil }
            return StepWords(
                .edit, "edit", files.count > 1 ? "\(files.count) files" : StepWords.name(path),
                path: files.count > 1 ? nil : path)
        case "ls", "tree", "du", "eza": return StepWords(.read, "look", StepWords.place(plain.first ?? "."))
        case "find", "fd": return StepWords(.search, "look", "through the files")
        case "rg", "grep", "ag", "ack", "egrep", "fgrep":
            guard let pattern = plain.first else { return StepWords(.search, "search", "the code") }
            return StepWords(.search, "search", "for " + StepWords.quoted(pattern))
        case "pwd", "which", "whereis", "uname", "env", "printenv", "whoami", "id", "date", "hostname", "df", "free",
            "ps", "top", "lsof", "ss", "netstat", "nproc":
            return StepWords(.read, "check", "the machine")

        case "rm", "trash", "rmdir": return files("delete", plain)
        case "mv": return files("move", Array(plain.prefix(1)))
        case "cp", "rsync": return files("copy", Array(plain.prefix(1)))
        case "mkdir", "touch": return files("create", plain)
        case "chmod", "chown": return files("change", Array(plain.dropFirst()), "the permissions of ")
        case "patch": return StepWords(.edit, "apply", "a patch")
        case "tar", "unzip", "gunzip", "zip": return StepWords(.command, "unpack", "an archive")

        case "curl", "wget", "http", "xh":
            let url = plain.first { $0.contains("/") || $0.contains("localhost") || $0.contains(".") }
            return StepWords(.web, "request", url.map(StepWords.address) ?? "a page")
        case "sleep": return StepWords(.command, Verb("wait"))
        case "kill", "pkill", "killall": return StepWords(.command, "stop", "a process")
        case "docker", "podman", "docker-compose":
            if plain.first == "build" || plain.contains("build") { return Purpose.build.words }
            let starts = plain.contains("up") || plain.first == "run" || plain.first == "start"
            return StepWords(starts ? .command : .read, starts ? "start" : "check", "the containers")
        case "kubectl", "helm", "aws", "gcloud", "az":
            let ships = ["apply", "deploy", "upgrade", "rollout"].contains(plain.first ?? "")
            return ships
                ? Purpose.deploy.words : StepWords(.command, "run", short(command.words.joined(separator: " ")))

        case "bash", "sh", "zsh":
            // `bash -lc 'pnpm test'` is about the line it is given.
            if let flag = arguments.firstIndex(where: { $0.hasPrefix("-") && $0.hasSuffix("c") }),
                flag + 1 < arguments.count
            {
                return strongest(ShellReader.commands(in: arguments[flag + 1]).compactMap(reading))
                    ?? StepWords(.command, "run", "a script")
            }
            return plain.first.map { script(StepWords.name($0)) } ?? StepWords(.command, "run", "a script")
        case "node", "tsx", "ts-node", "python", "python3", "ruby", "php":
            if arguments.contains("--test") { return Purpose.tests.words }
            if arguments == ["--version"] || arguments == ["-v"] || arguments == ["-V"] {
                return StepWords(.read, "check", "the version of \(tool)")
            }
            // A program given on the command line or read from a document.
            if arguments.contains(where: { ["-e", "-c", "-p", "-lc", "--eval", "-"].contains($0) }) || plain.isEmpty {
                return StepWords(.command, "run", "a script")
            }
            return StepWords(.command, "run", StepWords.name(plain[0]))
        default: break
        }

        if let purpose = tools[tool] {
            return purpose == .install ? installs(plain) : purpose.words
        }
        if let purposes = subcommands[tool] {
            guard let purpose = (plain.first ?? arguments.first).flatMap({ purposes[$0] }) else { return nil }
            return purpose == .install ? installs(Array(plain.dropFirst())) : purpose.words
        }
        if tool == "prettier" {
            return (arguments.contains { $0 == "--check" || $0 == "-c" || $0 == "-l" } ? Purpose.lint : .format).words
        }
        if arguments == ["--version"] || arguments == ["-v"] || arguments == ["-V"] {
            return StepWords(.read, "check", "the version of \(tool)")
        }
        // A script of the project's own.
        if command.words.first?.contains("/") == true { return script(tool) }
        return nil
    }

    /// The command inside the ones that only change how it runs.
    private static func unwrapped(_ words: [String]) -> [String] {
        var words = words[...]
        while let first = words.first {
            let name = StepWords.name(first)
            if let equals = first.firstIndex(of: "="),
                first[..<equals].allSatisfy({ $0.isLetter || $0.isNumber || $0 == "_" }),
                equals != first.startIndex
            {
                words.removeFirst()  // NAME=value
            } else if [
                "sudo", "env", "time", "nohup", "exec", "command", "nice", "do", "then", "else", "!", "cross-env",
                "xvfb-run", "stdbuf", "caffeinate", "dotenv", "--",
            ].contains(name), words.count > 1 {
                words.removeFirst()
                while words.count > 1, words.first?.hasPrefix("-") == true { words.removeFirst() }
            } else if name == "timeout", words.count > 2 {
                words.removeFirst()
                while words.count > 2, words.first?.hasPrefix("-") == true { words.removeFirst() }
                words.removeFirst()  // how long
            } else if ["uv", "poetry", "pipenv", "rye", "bundle"].contains(name), words.count > 2,
                ["run", "exec"].contains(words[words.startIndex + 1])
            {
                words.removeFirst(2)
            } else if ["python", "python3"].contains(name), words.count > 2, words[words.startIndex + 1] == "-m" {
                if words[words.startIndex + 2] == "http.server" { return ["http-server"] }
                words.removeFirst(2)
            } else {
                break
            }
        }
        return Array(words)
    }

    // MARK: Package managers

    private static func packages(_ tool: String, _ arguments: [String]) -> StepWords {
        // Flags, and the values of those that take one, are about where.
        let valued: Set<String> = ["--filter", "-F", "-C", "--dir", "--prefix", "--cwd", "--workspace"]
        var rest: [String] = []
        var i = 0
        while i < arguments.count {
            if valued.contains(arguments[i]) { i += 2; continue }
            if rest.isEmpty, arguments[i].hasPrefix("-") { i += 1; continue }
            rest.append(arguments[i])
            i += 1
        }
        if rest.first == "workspace", rest.count > 2 { rest.removeFirst(2) }
        let names = rest.dropFirst().filter { !$0.hasPrefix("-") }

        switch rest.first {
        case nil: return Purpose.install.words
        case "install", "i", "ci", "add", "update", "up", "upgrade", "link": return installs(names)
        case "remove", "rm", "uninstall", "un":
            return StepWords(.command, "remove", StepWords.said(names.prefix(2).joined(separator: " and ")))
        case "test", "t": return Purpose.tests.words
        case "publish": return StepWords(.ship, "publish", "the package")
        case "run", "run-script", "exec", "dlx", "x":
            guard let name = names.first else { return StepWords(.command, "run", tool) }
            return reading(.init(words: names)) ?? script(name)
        case let name?:
            // `pnpm vitest run`, `pnpm db:seed`: a tool, else a script.
            return reading(.init(words: rest)) ?? script(name)
        }
    }

    private static func installs(_ names: [String]) -> StepWords {
        let names = names.filter { !$0.hasPrefix(".") }
        switch names.count {
        case 1, 2: return StepWords(.command, "install", StepWords.said(names.joined(separator: " and ")))
        default: return Purpose.install.words
        }
    }

    /// A project's own script, by what its name says it is.
    private static func script(_ name: String) -> StepWords {
        let parts = Set(name.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init))
        func has(_ names: String...) -> Bool { !parts.isDisjoint(with: names) }
        if name.lowercased().contains("type-check") || has("typecheck", "types", "tsc") { return Purpose.types.words }
        if has("test", "tests", "e2e", "spec", "unit") { return Purpose.tests.words }
        if has("lint", "eslint") { return Purpose.lint.words }
        if has("format", "fmt", "prettier") { return Purpose.format.words }
        if has("migrate", "migrations", "migration") { return Purpose.migrate.words }
        if has("seed") { return Purpose.seed.words }
        if has("deploy", "release") { return Purpose.deploy.words }
        if has("codegen", "generate", "gen") { return Purpose.generate.words }
        if has("build", "compile", "bundle") { return Purpose.build.words }
        if has("check", "checks", "ci", "verify", "validate") { return Purpose.checks.words }
        if has("dev", "start", "serve", "preview") { return Purpose.server.words }
        if has("clean") { return Purpose.clean.words }
        return StepWords(.command, "run", StepWords.said(name))
    }

    // MARK: Files

    private static func reads(_ files: [String]) -> StepWords? {
        guard let path = files.first else { return nil }
        if files.count > 1 { return StepWords(.read, "read", "\(files.count) files") }
        return StepWords(.read, "read", StepWords.name(path), path: path)
    }

    private static func files(_ verb: String, _ files: [String], _ before: String = "") -> StepWords? {
        guard let path = files.first else { return nil }
        return StepWords(.command, verb, before + (files.count > 1 ? "\(files.count) files" : StepWords.name(path)))
    }

    // MARK: Git

    private static func git(_ arguments: [String]) -> StepWords? {
        var rest = arguments[...]
        while let first = rest.first, first.hasPrefix("-") {
            rest = rest.dropFirst(first == "-C" || first == "-c" ? 2 : 1)
        }
        guard let sub = rest.popFirst() else { return nil }
        let plain = rest.filter { !$0.hasPrefix("-") }
        switch sub {
        case "status", "diff": return StepWords(.read, "check", "what changed")
        case "log", "show", "blame", "reflog", "shortlog": return StepWords(.read, "read", "the history")
        case "commit": return StepWords(.ship, "commit", message(Array(rest)))
        case "push":
            let forced = rest.contains { $0.hasPrefix("--force") || $0 == "-f" }
            // `origin HEAD:main`: the branch is what comes after the colon.
            let branch = plain.dropFirst().last.map { String($0.split(separator: ":").last ?? "") } ?? ""
            return StepWords(
                .ship, forced ? "force-push" : "push", branch == "HEAD" ? "" : StepWords.said(branch, limit: 40))
        case "add": return StepWords(.command, "stage", "the changes")
        case "checkout", "switch":
            if rest.contains(where: { $0 == "-b" || $0 == "-c" || $0 == "-B" }) {
                return StepWords(.command, "create", "the branch \(StepWords.said(plain.first ?? "", limit: 40))")
            }
            if rest.contains("--") || plain.isEmpty { return StepWords(.command, "revert", "changes") }
            return StepWords(.command, "switch", "to \(StepWords.said(plain[0], limit: 40))")
        case "restore", "reset", "clean": return StepWords(.command, "revert", "changes")
        case "pull": return StepWords(.command, "pull", "the latest changes")
        case "fetch": return StepWords(.read, "fetch", "the latest changes")
        case "merge": return StepWords(.command, "merge", StepWords.said(plain.first ?? "", limit: 40))
        case "rebase":
            return StepWords(.command, "rebase", plain.first.map { "onto \(StepWords.said($0, limit: 40))" } ?? "")
        case "cherry-pick", "revert", "am": return StepWords(.command, "apply", "a commit")
        case "apply": return StepWords(.edit, "apply", "a patch")
        case "stash": return StepWords(.command, "stash", "the changes")
        case "tag": return StepWords(.ship, "tag", StepWords.said(plain.first ?? "the commit", limit: 40))
        case "clone": return StepWords(.command, "clone", plain.first.map(StepWords.name) ?? "a repository")
        case "branch", "remote", "rev-parse", "ls-files", "ls-remote", "describe", "config", "worktree", "merge-base",
            "grep":
            return StepWords(.read, "check", "the repository")
        default: return nil
        }
    }

    /// A commit's message, its first line: also from the here-document
    /// agents write it in (`-m "$(cat <<'EOF' …)"`).
    private static func message(_ arguments: [String]) -> String {
        guard let flag = arguments.firstIndex(where: { $0 == "-m" || $0 == "-am" || $0 == "--message" }),
            flag + 1 < arguments.count
        else { return "the changes" }
        var lines = arguments[flag + 1].split(whereSeparator: \.isNewline)
        if lines.first?.hasPrefix("$(") == true { lines.removeFirst() }
        guard let first = lines.first else { return "the changes" }
        return StepWords.quoted(first.trimmingCharacters(in: .whitespaces))
    }

    private static func github(_ plain: [String], _ arguments: [String]) -> StepWords? {
        let verb = plain.dropFirst().first
        switch (plain.first, verb) {
        case ("pr", "create"): return StepWords(.ship, "open", "a pull request")
        case ("pr", "merge"): return StepWords(.ship, "merge", "the pull request")
        case ("pr", "comment"), ("pr", "review"), ("pr", "edit"): return StepWords(.ship, "update", "the pull request")
        case ("pr", "checkout"): return StepWords(.command, "switch", "to the pull request")
        case ("pr", "checks"), ("run", _), ("workflow", _): return StepWords(.read, "check", "CI")
        case ("pr", _): return StepWords(.read, "read", "the pull request")
        case ("issue", "create"): return StepWords(.ship, "open", "an issue")
        case ("issue", _): return StepWords(.read, "read", "the issue")
        case ("release", "create"): return StepWords(.ship, "publish", "a release")
        case ("repo", "clone"):
            return StepWords(.command, "clone", plain.dropFirst(2).first.map(StepWords.name) ?? "a repository")
        default: return StepWords(.read, "check", "GitHub")
        }
    }
}
