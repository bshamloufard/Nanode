# 0028 The iOS code reader: one reader for files, diffs and artifacts; code coloured as content

Date: 2026-12-11. Status: provisional (the agent that built the reader).

The owner asked for files opened from the workspace to be coloured and
legible, and reported that long code was cut off and could not be
scrolled. Files, a thread's changes and an artifact's text now open in one
reader (`ios/App/DesignSystem/Code.swift`), coloured by an on-phone
highlighter (`ios/App/Model/Syntax.swift`). The colours are in
`CodePalette` (`ios/App/DesignSystem/Palette.swift`) and in
[`ios-colour.md`](../ios-colour.md), section 10.

## What was wrong

Code was a SwiftUI `LazyVStack` of lines inside a `ScrollView` that
scrolled both ways. A lazy stack only measures the rows it has made, so
the scroll view took the screen's width as the content's: a line longer
than the screen was clipped, and there was nothing to scroll sideways to.
The same view drew diffs and artifact text, so all three had the fault.

## The decision

1. **One reader, built on a text view.** A UIKit `UITextView` on TextKit 1
   draws the whole document as one attributed string: it lays out only
   what is on screen, scrolls any length, and its text can be selected and
   copied. The line numbers are drawn beside it in a gutter that stays at
   the left edge; a diff's added and removed rows are tinted edge to edge
   by its layout manager.
   *Why:* the cut-off was a layout fault, not a styling one; a text view
   measures every line by construction.
2. **Lines wrap by default; wrapping is a toggle that is remembered.** A
   wrapped line continues two columns in from its own code (a hanging
   indent, the sign of a diff counted as code's margin), and it never
   breaks inside its own indentation. Unwrapped, the page scrolls sideways
   and the line numbers stay put. The ⋯ menu holds "Wrap lines" and
   "Copy all", and the title says the language, the lines and the size.
   *Why:* on a phone, reading without sideways scrolling is the common
   case; comparing alignment is the rare one, and one tap away.
3. **Sideways scrolling belongs to the page, not the text view.** UIKit
   keeps a text view's text container as wide as the view, whatever it is
   told. So an unwrapped document is a text view as wide as its widest
   line, inside a scroll view that only scrolls sideways; the text view
   only scrolls down. A line longer than 4096 pt (a minified file) still
   wraps there, so the page stays small enough to draw.
   *Why:* widening the text container by hand was tried first and fails:
   the text view resets the container to its own width and draws nothing
   past it.
4. **The highlighter is on the phone, a small scanner per family of
   languages, not a parser.** Thirty-four languages by file name: C-like
   and scripting languages, shells, data and config formats, CSS, SQL;
   HTML and XML with the CSS and JavaScript they hold; Markdown. It reads
   well-formed code right and never fails on the rest, which only reads
   plainer. It runs off the main thread when a file opens.
   *Why:* the daemon sends text; a grammar engine (tree-sitter, a
   JavaScript highlighter in a web view) would add a dependency and a
   second rendering path for one screen.
5. **Code is content, coloured as the terminal is.** Its hues say what a
   word is, not how the app is doing, so they are the terminal's hues at
   its bright lightness and a little calmer, because a page of code is
   read for minutes. Plain code is the long-reading grey; comments step
   back to the supporting grey, which is still the floor for text that
   must be read. No span is bold, italic or on a fill.

| What | Colour | Hex | APCA Lc on `background` |
|---|---|---|---|
| Plain code | `textStrong` | `#D1D1D1` | 78 |
| Keyword | oklch(0.79 0.11 330) | `#E3A1DC` | 63 |
| Decorator, directive, doctype | oklch(0.78 0.07 330) | `#D2A8CD` | 62 |
| String | oklch(0.80 0.10 152) | `#8CD19E` | 69 |
| Number, constant | oklch(0.84 0.09 72) | `#EFC189` | 74 |
| Type, attribute, key | oklch(0.82 0.08 205) | `#83D4DD` | 72 |
| Function, tag | oklch(0.80 0.10 250) | `#8CC3FC` | 67 |
| Comment | `textSecondary` | `#B7B7B7` | 63 |

Code sits on `background`, so it is measured there. All are inside sRGB,
and every colour clears Lc 60, APCA's floor for text that must be read.
Two changed while this was measured: the keyword was 0.78 (Lc 61) and the
decorator 0.74 0.09 (Lc 55), and comments were `textTertiary` (Lc 48),
a label grey under that floor.

## What was given up

- **No language server, no folding, no search in the file.** The reader
  reads. Search is the obvious next step if files get long in use.
- **No diagonal scrolling when unwrapped.** The page scrolls sideways and
  the text scrolls down; each drag picks one, as most code viewers on a
  phone do.
- **A scanner gets some code wrong.** A Python f-string's braces, a
  JavaScript regular expression and a shell heredoc read as plain or as a
  string. Wrong colour, never wrong text.

## How it was checked

In the simulator (`-demoScene files`, `-demoScene diff`): a 116-line
Python file and a 63-line HTML page with a style and a script, wrapped and
unwrapped, scrolled to the last line and to the end of the longest line;
turning wrapping on and off keeps the same line at the top; a diff's tints
run edge to edge and its wrapped lines hang under their code.
`AppTests/SyntaxTests.swift` checks language detection, the spans of
Python, HTML (with its CSS and JavaScript) and Swift, and that no
language's spans overrun or overlap on broken text.
