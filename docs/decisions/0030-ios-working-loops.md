# 0030 Four Working loops: the mark plays the loop of whoever's work it shows, chosen by a stable hash of that agent's id

Date: 2026-12-11. Status: replaced by [0037](0037-ios-one-line.md).
The status language's design page adds three loops to Working (tower,
press, sort), beside the round that 0027 built. Its rules: the loop
never carries meaning, only Working varies, a thread keeps its loop,
every loop starts tidy, and the colour and blocks are the same. This is
how the app picks a loop, and what was built.

## What was decided

- **Ported, not redrawn.** `towerAt`, `pressAt` and `sortAt` are the
  prototype's `knot2.js` line for line, with their constants
  (`MarkShapes` for the pieces, `MarkStates.tower/press/sort` for the
  motion). Golden values from the prototype check them to 1e-9 (108
  poses: each loop at nine times with 0 to 3 helpers; 8 morphs in and
  out). The renderer and the shader are unchanged: a loop is six boxes,
  like every other pose, and morphs in and out through `MarkPose.morph`.
- **One state, four ways.** Working stays one case, `.work`. How it is
  played is a `WorkLoop` (`round`, `tower`, `press`, `sort`), the one
  place that knows the loops: each has a period, a still time and a
  pose. A fifth loop is a case and a pose function. Nothing else counts
  the loops; the still-frame cache keys on the loop only for Working.
- **The loop belongs to whoever's work it is.** A view says whose work
  its marks show with `.markOwner(id)`, an environment value read by
  every `StatusMark` below it. The thread screen sets the thread's id
  (its header, its timeline and its steps), a thread row and an origin
  chip set the thread's id, and a helper's row and sheet set the
  helper's id. So the header, the row and the running step of one
  thread play one loop, and a helper plays its own. A mark that nobody
  owns (the gallery's) plays the round.
- **The id is hashed, the same on every launch.** Swift's `Hasher` is
  seeded per process, so it is not used: FNV-1a 64 over the id's UTF-8,
  then MurmurHash3's finaliser so that every bit depends on every byte.
  The high 32 bits pick the loop (mod 4); the low 32 bits are a phase
  in 0..<1. Three values are pinned in a test and were checked against a
  separate implementation, so a change to the hash fails the tests
  rather than reshuffling every user's loops.
- **Every loop starts tidy.** A thread that changes into Working, or a
  mark that changes loop, starts at the loop's first frame, so the morph
  lands on a clean shape. Only a mark that appears already working (a
  list that opens on working threads, a row scrolled into view) starts
  part way, at its phase × the loop's period. So eight working threads
  that appear together are out of step, even those on one loop. The
  cost: a thread's row and its header may be at different frames of the
  same loop. A first version ran Working on the shared clock so they
  always agreed; it broke "starts tidy", and was replaced.
- **Unchanged:** one display link for every moving mark, still frames
  drawn once and shared, marks off the screen skipped, the clock only
  while a moving mark is on screen, Reduce Motion (each loop's own still
  frame) and Low Power Mode.

### Still frames

What Reduce Motion shows, and what the gallery shows as each loop's
still:

| Loop | Still frame |
|---|---|
| round | 0027's |
| tower | the small plate on the left, the middle one just set down on the big one on the right |
| press | after the first blow: the stock squashed and spread, the ram back up |
| sort | in order, shortest first |

### The tower's helpers keep their own beat

In the tower, helpers hop at the side on a 1.76 s beat, which does not
divide the tower's 10.92 s. That is the prototype's; the tower with
helpers does not repeat exactly each period, and the test that a loop
repeats checks the tower without helpers.

## Why a hash and not a dealer

The design page asked for the choice by the thread's id. The other way
considered was a dealer: hand loops out in turn (by creation order, or
the least-used loop, remembered). It spreads a list perfectly, but it
needs the whole ordered list wherever a mark is drawn (a helper's sheet,
an origin chip), a deleted thread reshuffles the loops of the others,
and the memory is state per device. The hash needs only the id.

The cost is chance. Over 200,000 random UUIDs the hash is even: each
loop gets about a quarter, each tenth of the phase about a tenth (a test
holds 20,000 to within 1.5 and 1.2 points). But a short list is not
even. For eight working threads at once:

| | Share of lists |
|---|---|
| some loop missing | 38% |
| the most on one loop is 2 | 3.8% |
| the most on one loop is 3 | 51% |
| the most on one loop is 4 | 34% |
| the most on one loop is 5 | 9% |
| the most on one loop is 6 or more | 1.6% |
| all eight on one loop | about 1 in 16,384 |

Two threads on one loop that appear together are out of step by their
phases; 52% of eight-thread lists have a pair within 5% of a period of
each other, which reads as two marks moving together. If that bothers
the owner on a phone, the dealer is the change to make.

Choosing the loop by the kind of work (a command, files, the browser)
was ruled out by the design page: the loop never carries meaning. The
words beside the mark say what the work is.

## Measured

In the iOS simulator on a Mac (iPhone 17 Pro, debug build), CPU over
10 s after 4 s to settle, and the clock's own figure for the main
thread per tick. The bench (`-statusMarks bench`) is forty marks in a
list, about fifteen on screen: every sixth is working and the others
think, boot, wait, write and ask, with 0 to 3 helpers. Its working rows
now take the four loops in turn, so the three on screen play the round,
the tower and the press (the sort is further down).

Both builds were measured the same day on the same simulator: the one
before this change (02531c8, every working row the round) and this one.
The bench was run three times each; one mark once per loop.

| | Before: CPU | Before: per tick | Now: CPU | Now: per tick |
|---|---|---|---|---|
| Forty marks in a list (15 drawn per tick) | 9.4% | 0.72–0.76 ms | 9.3–9.5% | 0.75–0.78 ms |
| One moving mark: round | 7.4% | 0.49 ms | 7.2% | 0.41 ms |
| One tower | | | 7.0% | 0.32 ms |
| One press | | | 6.9% | 0.48 ms |
| One sort | | | 6.5% | 0.32 ms |
| Forty still marks | | | 0.3% | no ticks |

Mixed loops cost what the round alone cost: a loop is six boxes in the
same draw, and its pose is a few dozen arithmetic operations. The clock
runs at 60 ticks a second either way. (0027 read 10% and 0.79 ms
for the list on another day; the build before this change reads 9.4%
today, so the gap is the day, not the marks. One cold first run read
13%; no later run came near it.)

Most of the busy time is in the simulator's Metal layer, so these are an
upper bound; on a phone they have not been measured.

## Seen in the simulator

The gallery (`-statusMarks gallery`, `threads`, `one -statusMarksLoop
<loop>`) shows each loop in the header with 0 and 3 helpers, each still,
frame strips, the morphs in and out, and eight working threads in a
list. In the sample scenes, a working thread's header, running step and
sidebar row play the same loop; a background thread's header and its
row play its own; a helper's sheet plays the helper's loop while the
thread plays its own. Under Reduce Motion every mark holds its loop's
still frame.

Two traits of the design were kept as they are:

- **The tower's pile travels.** The plates move between three pegs, so
  the mark's weight shifts from one end of its slot to the other. At
  16–20 pt the tower also reads lighter and smaller than the other
  loops: the smallest plate (0.15 wide) is a speck, and much of the
  time the pile sits at one end. A proposal for the owner, not made:
  bring the pegs closer (less travel, larger plates for the same
  bounds), or widen the plates to about 0.2, 0.28 and 0.36.
- **One tower frame looks like the press.** With two or three plates on
  one peg the tower is a stepped pile, much like the press's struck
  frame. Since the loop means nothing, the likeness costs only variety.

## Left open

- How the four loops feel, and what they cost, on a real phone.
- Whether the tower holds up at 16–20 pt (above).
- Whether chance repeats in a short list bother anyone (the dealer).
