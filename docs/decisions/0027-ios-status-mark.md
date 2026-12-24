# 0027 The iOS status mark: the approved shaded blocks, drawn with Metal, one clock, still frames cached

Date: 2026-12-10. Status: replaced by [0037](0037-ios-one-line.md).
The owner approved the third pass of the status language: a few small
blocks, seen from above and shaded, that take a shape for each state and
morph from one to the next. This is what was built of it, and how.
It says what a thread is doing in three places: its row in the thread
list, a line under the thread's title, and, while the thread is under
way, the timeline's last row (the mark, the words shimmering, the turn's
clock, and the last line of a task waited for). It also marks a running
step or helper, a decision and a turn's end. The connection and the
machine panel keep their dots for now.

## What was decided

- **Ported, not redrawn.** The model (`StatusMarkModel.swift`) is the
  prototype's `knot2.js` line for line: the same shapes, timings, easing,
  camera and palettes. Golden values from the prototype check it to
  1e-9 (78 poses, 7 morphs, the bounds, a mixed ramp; decision 0030
  adds Working's three other loops, checked the same way). The one change
  is a fix: the prototype set the vertical centre with the wrong sign,
  so every mark sat about 0.054 × its size too high (1.2 pt at 22 pt).
  It is centred now.
- **The faces are shaded.** That is a hue on more than a mark, so it is
  exception 6 in [`ios/colour.md`](../ios/colour.md#4-the-exceptions):
  one light, four stops of one palette, nothing behind it.
- **Metal, with a depth buffer.** Loops never cross (the prototype's own
  check, ported as a test). But 101 of the 110 morphs pass a block
  through another by up to 0.3 units on the way; the prototype relies on
  its GPU depth buffer for that. Drawn in painter's order on the CPU
  (Core Animation layers, Canvas, Core Graphics), those frames would
  pop. So the prototype's shader is ported to Metal and drawn with depth
  and 4× multisampling, in one instanced draw of at most six cubes. The
  multisample and depth targets are memoryless.
- **Push, one clock.** A SwiftUI `TimelineView` redraws through the view
  graph every frame; published measurements put fifty such views at
  about half a core at 120 Hz, against about 1% for Core Animation's
  push model. So one shared `CADisplayLink` (`StatusMarkClock`) draws
  every moving mark into one command buffer per tick. It runs only while
  a moving mark is in a window and the scene is active, at 30–60 Hz
  (preferred 60), and 15–30 Hz in Low Power Mode. A mark off the screen
  is skipped.
- **A still mark costs nothing per frame.** Rest, done, stop and offline,
  a failed mark once it has shaken, and every mark under Reduce Motion
  are drawn once into an image that is set as the layer's contents and
  shared by every mark with the same state, helpers and size (and, for
  Working, loop).
- **One picture at a time.** A mark has two layers, the still image and
  the live one, and shows one. When a mark that held still starts to
  move, the still image stays under the first live frame (which draws
  the same pose, so the change leaves no gap) and is taken down with the
  second; a mark that appears already moving never puts one up. The
  first build left it up: every moving mark had its loop's still frame
  behind it. `StatusMarkViewTests` holds this.
- **Appearing is not the event.** Only a change plays from its start. A
  mark that appears already failed (a row scrolled into view) has
  landed and does not shake again; one that appears working starts at
  its phase (decision 0030).
- **A mark morphs; two marks swap.** Where one place shows a status mark
  in every state (a header, a sheet's status line), it is one view, so
  the blocks turn into the next shape. Where a status mark gives way to
  a different kind of mark (a step's working blocks to its check disc),
  the old one leaves before the new one lands (`AnyTransition.swap`). A
  crossfade drew the two over each other for 0.6 s.
- **Crisp at 16–22 pt.** The drawing's side in pixels has the slot's
  parity, so the mark sits on whole pixels.
- **The shader is compiled from source at launch, off the main thread**
  (`StatusMarkShader.swift`, `StatusMarkRenderer.prepare()`): 10 ms once
  Metal has cached it, 40–120 ms on a first launch, in the simulator. A
  mark that draws before it is done waits for that one compile. The
  build machine has no Metal toolchain, and a `.metal` file would make it
  a dependency of every build; with the toolchain installed
  (`xcodebuild -downloadComponent MetalToolchain`) the source could move
  to a `.metal` file and the compile would go. A test compiles the source
  so a mistake in it fails in the tests, not on screen.

## What a thread's status shows

`ThreadMapper.activity` reads the open items of the turn: open reasoning
is **think**, an open call on the files channel is **write**, any other
open call or a message is **work** (played as one of four loops, chosen
by whose work it is: decision 0030), and the latest open item wins. Each
running subagent call is a **helper** (at most three); a subagent's own
calls are not the thread's. Starting, waking, sending and waiting for a
machine are **boot**; a pending decision is **ask**; waiting on a task is
**wait**; asleep is **rest**; then **done**, **stop** and **fail**.
The words beside the mark in the header stay: "Working", or "Running 2
helpers". What the agent is at is said by the timeline's live row
(decision [0034](0034-ios-thread-as-a-story.md)).

Not shown yet: **offline** (the header says the connection in words), a rest
that is dimmed or queued, and done or failed turning grey once seen.

## Measured

In the iOS simulator on a Mac (iPhone 17 Pro, debug build), over 10 s:

| | CPU | Main thread per tick |
|---|---|---|
| One moving mark | 7.3% | 0.36 ms |
| Forty moving marks in a list (15 on screen) | 10% | 0.79 ms |
| Forty still marks | 0.2% | no ticks |
| Forty pulsing dots, as before | 7.6% | no clock |
| Forty moving marks, app in the background | 0.7% | no ticks |

Most of the busy time is in the simulator's Metal layer, so these
figures are an upper bound; on a phone it has not been measured.
Decision 0030 measures the list again with Working's four loops mixed,
beside this build on the same day.

## Left open

- How it feels and what it costs on a real phone, with Instruments.
- The other screens' indicators.
