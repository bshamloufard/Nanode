# iOS: motion at 120 Hz

The iPhone's ProMotion display refreshes up to 120 times a second, so a
frame has 8.3 ms. What moves under a finger (the panels: the thread list,
the main panel, the machine) has to make every one of them. These are the
rules that keep it there, and how to check.

## The rules

1. **Opt in.** `CADisableMinimumFrameDurationOnPhone` is set in
   `ios/project.yml`. Without it Core Animation does not give an iPhone app
   more than 60 Hz for its display links and its own animations.

2. **A value that changes every frame is read only by what it moves.**
   The panels' positions live in `PanelMotion`, an `@Observable` read only
   by small modifiers (`SidebarHaze`, `SidebarFocus`, `MainPanelSlide`,
   `MachineSlide`, `Displaced`, the thread list's `ListArrival` and
   `BottomRowArrival`). A drag re-evaluates those and nothing else: not
   the navigator, not a panel's content, not the thread list's rows, not
   the timeline. Never keep a per-frame value in `@State` high in the
   tree, in the environment, or as an argument to a view with real
   content. The thread list's settle is played the same way, one value a
   display-link frame (`Motion.sidebarCurve`), because a SwiftUI animation
   would hand the blur, a UIKit view, its end value at once.

   One thing does not follow the finger: the list and its bottom row
   appearing over the blur. They come and go in their own short time
   (`Motion.listAppear`) as the drag passes `PanelMotion.listStart`. Tied
   to the finger, a slow drag held the list half faded, grey on grey. The
   list's position still follows the finger, at one rate the whole way, so
   it is never seen standing still while it fades. The bottom row leaves
   ahead of the list, the moment a drag or a tap starts to close it, and
   is back if the list stays (`PanelMotion.bottomRowShown`).

   Nothing is created mid-motion: the list's bottom row is built once and
   only revealed. Making its glass buttons as the list arrived stalled a
   frame.

3. **Give Core Animation the outline.** A `.shadow` on a view makes the GPU
   draw that view off screen, every frame it moves, to find its edge. For a
   panel, that is the whole screen, twice (the shadow has two layers).
   `PanelShadow` draws the same shadow from a `shadowPath`, and the panel's
   clip is a plain rounded rectangle, all corners alike. At rest the main
   panel is not clipped at all, since the display's own corners round it.

4. **What loops forever runs in Core Animation.** A SwiftUI
   `phaseAnimator`/`keyframeAnimator` that repeats updates the view graph on
   the main thread every frame it is on screen, so a swipe shares the main
   thread with a dot. The pulsing dot, the ringing dot and the thinking
   shimmer are repeating `CAAnimation`s (`DesignSystem/Loops.swift`): set up
   once, then no work per frame. A new looping indicator goes there too.

5. **Ask for the full rate only while a panel moves.** Core Animation lowers
   the rate as an animation slows, so a settle used to finish at 60 Hz.
   `FullFrameRate` holds 80–120 Hz from the start of a drag to the end of
   its settle (Apple's advice for "high-impact" motion) and lets go after.
   The list's settle asks for the same through its own display link.

6. **Small and slow things stay slow.** The status marks' clock asks for
   60 Hz (30 in Low Power Mode). Timers that tick once a second use
   `TimelineView(.periodic(…, by: 1))`. Neither needs more.

7. **A motion ends in one change.** Whether a panel is moving decides who
   takes touches, so it is read off the panel's own values
   (`PanelMotion.moving`): the list is settling while it is not at its
   target. Do not keep "still moving" as a second value set after the last
   position. Two changes to an `@Observable` in one turn, under different
   transactions, make SwiftUI redraw between them, inside the second's
   `willSet`: a view drawn there reads the old value and is not told of the
   new one. The main panel was left taking no touch after the list closed,
   until a panel next moved.

## Measuring

On a phone, with an optimised build (an unoptimised one measures SwiftUI's
debug paths):

    cd ios && xcodebuild test -project Nanode.xcodeproj -scheme NanodeUITests \
      -destination 'platform=iOS,id=<device id>' -skipPackagePluginValidation \
      SWIFT_OPTIMIZATION_LEVEL=-O

`SidebarSwipePerfTests` swipes the thread list open and shut over a long
working thread and reports hitches (`XCTHitchMetric`) and the app's CPU.
The simulator reports no hitches.

`XCTHitchMetric` alone can say 0 while the app runs at 60 Hz: a frame that
is on time at 60 is not late. To see the rate itself, Instruments' Animation
Hitches template (`xcrun xctrace record --template 'Animation Hitches'
--device <id> --all-processes`) shows the frame intervals, and how many
offscreen passes each frame took. On a phone it keeps only a few seconds.

## What was measured (December 2026, iPhone 18 Pro, iOS 27.2)

The sidebar swipe benchmark. Frame times are from a temporary probe that
timed each frame of the main panel's motion.

| | Frames | Settle frames over 12.5 ms | App CPU per run |
|---|---|---|---|
| Before (Instruments, while swiping) | 58–60 a second | not measured | 7.18 s |
| Rules 1–2 | 120 a second while moving fast | 23%, p95 16.6 ms | 6.85 s |
| Rules 1–4 | the same | 27%: every frame of the slow tail at 60 Hz | 6.21 s |
| Rules 1–5 | 120 a second to the end | 0 of 2,308, p95 8.6 ms | 6.37 s |

Drag frames track the touches at 8.3 ms (median). A drag's first frame or
two, when the thread list is first drawn, can still take longer.
