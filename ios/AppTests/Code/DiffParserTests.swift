import Testing

/// A unified diff read into its files.
struct DiffParserTests {
    private func parse(_ text: String) -> DiffState { DiffParser.parse(text) }

    @Test func eachFileHasItsNameCountsAndLines() {
        let diff = parse(
            """
            diff --git a/src/cart/useCart.ts b/src/cart/useCart.ts
            index 4e1c9a2..9b07d3f 100644
            --- a/src/cart/useCart.ts
            +++ b/src/cart/useCart.ts
            @@ -8,3 +8,4 @@ export function useCart(id: string) {
             const [cart, setCart] = useState();
            -const total = cart.subtotal;
            +const promo = usePromo(id);
            +const total = promo.total ?? cart.subtotal;
             return total;
            diff --git a/README.md b/README.md
            index 1111111..2222222 100644
            --- a/README.md
            +++ b/README.md
            @@ -1 +1 @@
            -# Cart
            +# The cart
            """)
        #expect(diff.preface.isEmpty)
        #expect(
            diff.files.map(\.change) == [
                FileChangeState(path: "src/cart/useCart.ts", added: 2, removed: 1),
                FileChangeState(path: "README.md", added: 1, removed: 1),
            ])
        #expect(
            diff.files[0].lines.first == DiffLine(text: "Line 8 · export function useCart(id: string) {", kind: .hunk))
        #expect(diff.files[0].lines.map(\.kind) == [.hunk, .context, .removed, .added, .added, .context])
        // That it starts at the top goes without saying.
        #expect(diff.files[1].lines.map(\.text) == ["-# Cart", "+# The cart"])
    }

    @Test func whatBecameOfAFileIsSaid() {
        let diff = parse(
            """
            diff --git a/src/limiter.ts b/src/limiter.ts
            new file mode 100644
            index 0000000..9b07d3f
            --- /dev/null
            +++ b/src/limiter.ts
            @@ -0,0 +1,2 @@
            +export const limit = 5;
            +export const windowSecs = 60;
            diff --git a/types/fetch.d.ts b/types/fetch.d.ts
            deleted file mode 100644
            index 9b07d3f..0000000
            --- a/types/fetch.d.ts
            +++ /dev/null
            @@ -1 +0,0 @@
            -declare function fetch(url: string): Promise<Response>;
            diff --git a/src/upload.js b/src/upload.ts
            similarity index 100%
            rename from src/upload.js
            rename to src/upload.ts
            diff --git a/logo.png b/logo.png
            index 1111111..2222222 100644
            Binary files a/logo.png and b/logo.png differ
            diff --git a/bin/run b/bin/run
            old mode 100644
            new mode 100755
            """)
        #expect(
            diff.files.map(\.change.path) == [
                "src/limiter.ts", "types/fetch.d.ts", "src/upload.ts", "logo.png", "bin/run",
            ])
        #expect(
            diff.files.map(\.notes) == [["new"], ["deleted"], ["was src/upload.js"], ["binary"], ["now executable"]])
        #expect(diff.files[0].lines.map(\.kind) == [.added, .added])
        #expect(diff.files[1].lines.map(\.kind) == [.removed])
    }

    /// A line taken out that reads like a header is one of the file's lines.
    @Test func aLineThatReadsLikeAHeaderStaysInItsFile() {
        let diff = parse(
            """
            diff --git a/schema.sql b/schema.sql
            --- a/schema.sql
            +++ b/schema.sql
            @@ -4,3 +4,3 @@
             create table carts (
            --- a/old note
            +++ b/new note
             );
            """)
        #expect(diff.files.count == 1)
        #expect(diff.files[0].change == FileChangeState(path: "schema.sql", added: 1, removed: 1))
        #expect(diff.files[0].lines.map(\.kind) == [.hunk, .context, .removed, .added, .context])
    }

    @Test func aMissingLastNewlineIsNotALine() {
        let diff = parse(
            """
            diff --git a/.nvmrc b/.nvmrc
            --- a/.nvmrc
            +++ b/.nvmrc
            @@ -1 +1 @@
            -18.19.0
            \\ No newline at end of file
            +22.12.0
            \\ No newline at end of file
            """)
        #expect(diff.files[0].lines.map(\.text) == ["-18.19.0", "+22.12.0"])
    }

    @Test func aDiffThatIsNotGitsHasItsFilesToo() {
        let diff = parse(
            """
            Two small fixes.

            --- a.txt\t2026-12-16 10:00:00
            +++ a.txt\t2026-12-16 10:01:00
            @@ -1 +1 @@
            -one
            +1
            --- b.txt\t2026-12-16 10:00:00
            +++ b.txt\t2026-12-16 10:01:00
            @@ -1 +1 @@
            -two
            +2
            """)
        #expect(diff.preface == ["Two small fixes.", ""])
        #expect(diff.files.map(\.change.path) == ["a.txt", "b.txt"])
        #expect(diff.files.map(\.lines.count) == [2, 2])
    }

    /// `git format-patch` writes a mail around each commit.
    @Test func aPatchKeepsItsMessageAndNotItsSignature() {
        let diff = parse(
            """
            From 9b07d3f Mon Sep 17 00:00:00 2001
            Subject: [PATCH] Wait for the promo code
            ---
             src/cart.ts | 2 +-

            diff --git a/src/cart.ts b/src/cart.ts
            --- a/src/cart.ts
            +++ b/src/cart.ts
            @@ -1 +1 @@
            -a
            +b
            --\u{20}
            2.43.0

            """)
        #expect(diff.preface.count == 5)
        #expect(diff.files.count == 1)
        #expect(diff.files[0].change == FileChangeState(path: "src/cart.ts", added: 1, removed: 1))
    }

    /// A model counts badly: what it wrote is still shown.
    @Test func aHunkLongerThanItSaysIsReadToItsEnd() {
        let diff = parse(
            """
            --- a/x
            +++ b/x
            @@ -1,1 +1,1 @@
            -a
            +b
            +c
            """)
        #expect(diff.files[0].change == FileChangeState(path: "x", added: 2, removed: 1))
    }

    @Test func windowsLinesAreLines() {
        let diff = parse("diff --git a/x b/x\r\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n a\r\n-b\r\n+c\r\n")
        #expect(diff.files[0].lines.map(\.kind) == [.context, .removed, .added])
        #expect(LineDiff.split("a\r\nb\r\n").count == 2)
    }

    @Test func plainTextIsAllPreface() {
        #expect(parse("no diff here\nat all") == DiffState(preface: ["no diff here", "at all"]))
        #expect(parse("") == DiffState())
    }

    @Test func filesOfSeveralRepositoriesSayWhich() {
        let file = DiffParser.parse("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b").files
        let api = RepoDiffState(path: "api", base: "8f3a2c1", files: file, text: "", truncated: false)
        let web = RepoDiffState(path: "web", base: "4e1c9a2", files: file, text: "", truncated: false)
        #expect([api].files.map(\.change.path) == ["x"])
        #expect([api, web].files.map(\.change.path) == ["api/x", "web/x"])
    }
}
