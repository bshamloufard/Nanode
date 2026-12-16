import Testing

@Suite("Response layout")
struct MarkdownLayoutTests {
    @Test func preservesProseAroundFileDescriptionsAndUnfinishedCode() {
        let source = """
        ## What changed
        Files in `/site/`:
        - `index.html` contains the page
        - `/site/app.CSS` controls layout
          and spacing
        See [preview](http://localhost:8080).
        ```sh
        - not a list
        """
        #expect(MarkdownLayout.parse(source) == [
            .heading("What changed"), .paragraph("Files in `/site/`:"),
            .list(["`index.html` contains the page", "`/site/app.CSS` controls layout\nand spacing"]),
            .paragraph("See [preview](http://localhost:8080)."), .code("- not a list")
        ])
        #expect(MarkdownLayout.fileExtension("`/site/app.CSS` controls layout") == "css")
    }

    @Test func ordinaryBulletsKeepTheirText() {
        let items = ["`npm run app.js`", "`https://example.com`", "Open `file.txt`", "`test.md", "`dir/`"]
        #expect(items.compactMap(MarkdownLayout.fileExtension).isEmpty)
        #expect(MarkdownLayout.parse(items.map { "- " + $0 }.joined(separator: "\n")) == [.list(items)])
    }
}
