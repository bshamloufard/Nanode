import SwiftUI
import UIKit

/// A document, full page: scrolls down, and sideways when `wraps` is off.
/// Its text can be selected and copied; the line numbers cannot. A file
/// with nothing in it says so. Of a diff's files the one being read is in
/// focus.
struct CodeReader: View {
    let document: CodeDocument
    var wraps: Bool
    /// The file of a diff to open at; nil opens at the top.
    var path: String?

    var body: some View {
        if document.text.isEmpty {
            EmptyState(mark: .symbol("doc"), title: "Empty file")
        } else {
            CodeScroll(document: document, wraps: wraps, path: path, look: .page, room: 0, startsAtEnd: false)
        }
    }
}

/// The same behind one of the machine's rows, on the ground there and in
/// line with the row. `hidden`: how much of its lower end cannot be seen
/// just now; it can be scrolled past that.
struct CodeBehind: View {
    let document: CodeDocument
    let wraps: Bool
    let hidden: CGFloat
    /// Its end is what counts: it opens there and stays there.
    var startsAtEnd = false
    /// It is being written: a caret stands at its end.
    var isLive = false
    /// How tall it is, while its end is in sight; 0 while the user reads
    /// further up.
    var grew: (CGFloat) -> Void = { _ in }

    /// Where its lines start, under the row's name.
    static let textX: CGFloat = 66

    var body: some View {
        CodeScroll(document: document, wraps: wraps, path: nil, look: .behind, room: hidden, startsAtEnd: startsAtEnd, isLive: isLive, grew: grew)
    }
}

/// Where the code stands: on a page of its own, or behind a machine's row.
enum CodeLook { case page, behind }

private struct CodeScroll: UIViewRepresentable {
    let document: CodeDocument
    let wraps: Bool
    let path: String?
    let look: CodeLook
    let room: CGFloat
    let startsAtEnd: Bool
    var isLive = false
    var grew: (CGFloat) -> Void = { _ in }

    func makeUIView(context: Context) -> CodeReaderView {
        CodeReaderView(look, startsAtEnd: startsAtEnd)
    }

    func updateUIView(_ view: CodeReaderView, context: Context) {
        view.outOfSight = room
        (view.text.isLive, view.grew) = (isLive, grew)
        view.show(document, wraps: wraps, at: path.flatMap { document.fileStarts[$0] })
    }
}
