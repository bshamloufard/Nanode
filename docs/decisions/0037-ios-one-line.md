# 0037 The app says it in blur, one line and words

Date: 2026-12-22. Status: the look is the owner's; how it is built is
provisional (the agent that built it). Built in five parts
([spec](../specs/ios-one-line.md)); this grows with them.

The owner's five points: blur means "not now"; one line and two dots say
what the agent is doing; the thread is words; the header is the one place
that says what is going on; the machine's side is history's twin.

Replaces [0027](0027-ios-status-mark.md) and
[0030](0030-ios-working-loops.md), and changes parts of
[0034](0034-ios-thread-as-a-story.md) (4) and
[0036](0036-ios-live-activity.md) (its mark).

## 1. The line

- **It is always the same line.** A pose is a direction at each of 168
  joints, a length and a middle, so any drawing can bend into any other. It
  goes home to a resting line first and starts its next status from there.
  Its colour changes at once: a line half blue and half green says nothing.
- **Core Animation plays it from paths worked out once.** The app does
  nothing per frame. *Turned down:* a display link that draws each frame,
  as the blocks had. It is one more thing on the main thread during a
  swipe, and needed a renderer, a shader and a cache of its own.
- **Tested against the design.** `AppTests/line.json` holds the points the
  design's own code draws, for every status and for three bends between
  them.
- **It moves only while something goes on.** At rest and asleep it is one
  still path. Done, failed and stopped play once, if they were seen to
  happen. With Reduce Motion nothing plays.
- **What a step is decides the status**, by the same reading its words come
  from. Between two steps the agent thinks.
- **History shows less than the header.** A thread's place in the list says
  that it needs its user, failed, starts, works or rests. It does not say
  what kind of work it does nor that it ended well, so neither is shown.
- **Never smaller than 33 × 22.** Below that it cannot be read, so the marks
  of 12 to 16 points went and their words stay.
- **On the Lock Screen** iOS plays one change per update, so the line goes
  from one drawing to the next. All drawings have the same parts, as iOS
  otherwise fades instead of bending.

What was given up: the header's title is cut sooner (some 190 points beside
the line, where it had 225), and a finished turn's header says how long it
took and not what it cost. The cost is still where the turn ends.

## How the line was checked

- `LineTests`: every drawing of all 17 statuses within 0.15 of a point (in a
  box 120 wide) of the design's, and three bends between statuses.
- Watched frame by frame in recordings, in the header and on the Lock Screen,
  through a run; on the smallest and largest iPhone, with the largest text,
  with Reduce Motion, offline and after a failure.
- On an iPhone 18 Pro (iOS 27.3, optimised), the thread list swiped open and
  shut (`SidebarSwipePerfTests`): no hitches before or after, and the app's
  processor time for it went from 3.35 s to 2.24 s.
