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
   `PanelMotion` exposes the machine position to `MainPanelSlide` and
   `MachineSlide`. SwiftUI only needs to know when the sidebar becomes
   visible or finishes closing. `SidebarTransition` drives the blur, the
   list's transform and two opacity values directly from `SidebarMotion`.

   The same goes for a value that changes once, in the middle of a motion.
   `PanelMotion.mainPanelDisplaced` is observed by the two composers that
   need it. It used to be an environment value, and setting one visits
   every view below it: 10 ms for a thread, on the swipe's first frame.

   The sidebar opens with a drag across 70% of the screen. The list
   fades in over 250 ms once the drag reaches 35% of that distance.
   Holding a drag there lets the fade finish. The footer stays in place
   and fades out over 130 ms as closing begins. A new drag can interrupt
   the spring at any point. Only the list stretches past its resting
   position.

3. **Never draw the thread to move it.** `BackdropView` blurs the live
   thread in Core Animation, which already has its pixels: the app sets a
   radius, a tint and a scale each frame. The blur varies across the
   screen, which needs Core Animation's private `variableBlur` filter;
   without it the system's even blur fades in. An earlier version captured
   the thread with `drawHierarchy` and blurred the picture in Metal. The
   capture froze the main thread for 72 ms as the list began to open and
   again as it began to close, at any resolution.

4. **Give Core Animation the outline.** A `.shadow` on a view makes the GPU
   draw that view off screen, every frame it moves, to find its edge. For a
   panel, that is the whole screen, twice (the shadow has two layers).
   `PanelShadow` draws the same shadow from a `shadowPath`, and the panel's
   clip is a plain rounded rectangle, all corners alike. At rest the main
   panel is not clipped at all, since the display's own corners round it.

5. **What loops forever runs in Core Animation.** A SwiftUI
   `phaseAnimator`/`keyframeAnimator` that repeats updates the view graph on
   the main thread every frame it is on screen, so a swipe shares the main
   thread with a dot. The pulsing dot, the ringing dot, the thinking
   shimmer and the edge hint are repeating `CAAnimation`s (`DesignSystem/Loops.swift`): set up
   once, then no work per frame. A new looping indicator goes there too.

6. **Ask for the full rate only while a panel moves.** Core Animation lowers
   the rate as an animation slows, so a settle used to finish at 60 Hz.
   `FullFrameRate` holds 80–120 Hz for machine gestures and settling.
   `SidebarTransition` requests the display's maximum rate for its
   spring and fades. It stops the display link once those finish.

7. **Small and slow things stay slow, at an exact rate.** The status
   marks' clock asks for exactly 60 Hz (30 in Low Power Mode). Never ask
   for a range such as 30–60: the display runs at one rate for everything
   on it, and to suit both that range and a panel's 80–120 it fell to 40,
   for the whole app, whenever one mark was moving. `CAFrameRateRange.full`
   and `.exactly(_:)` in `FrameRate.swift` are the only rates to use.
   Timers that tick once a second use `TimelineView(.periodic(…, by: 1))`.

8. **What streams costs only what it changes.** A reply grows up to twenty
   times a second, and `ThreadScreenState` is one value, so `ThreadView`
   runs for each word. What does not show the words is a view of its own
   that is equal while its inputs are: the header, the bottom bar, the
   machine panel off screen, each paragraph of a message (`MarkdownText`).
   Nothing in `ThreadView` may put a new closure in the environment: the
   link action lives in `confirmsLinks()`, which is made once.

9. **Lists in UIKit change only the rows that changed.** `SidebarList`
   makes the rows on screen, reuses them, and reconfigures the ones whose
   `Entry` differs. Its marks stop while it is hidden.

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

What settled the questions below was a temporary probe in the app: it logs
the time of every frame the app makes, and how long the main thread was
busy each time it woke, while it opens and closes the panels by itself.
To find what a wake spends its time on, `sample` the app in the simulator.

## What was measured (December 2026, iPhone 18 Pro, iOS 27.2)

The thread list opened and closed twelve times, half by tap and half by
drag, over a working thread; optimised build. A frame is the time between
two that the app made.

| | Frames made | Median | 95th percentile | Worst | Over 17 ms |
|---|---|---|---|---|---|
| Metal capture, marks at 30–60 | 433 | 25.0 ms | 27.8 ms | 33.5 ms | 390 |
| Live blur, marks at 60 exactly | 1,485 | 8.2 ms | 9.7 ms | 22.7 ms | 1 |
| and rules 2 and 9 | 1,488 | 8.3 ms | 9.3 ms | 14.9 ms | 0 |
| while a 3,000 to 9,000-character reply streams, before rule 8 | 1,219 | 8.4 ms | 22.7 ms | 34.4 ms | 140 |
| the same, after rule 8 | 1,461 | 8.2 ms | 14.0 ms | 24.6 ms | 11 |
| The machine panel, opened and closed 8 times | 1,977 | 8.3 ms | 10.7 ms | 18.8 ms | 1 |
| Scrolling a long thread for 12 s | 1,439 | 8.4 ms | 8.7 ms | 14.5 ms | 0 |

The first row leaves out the capture itself: 72 ms with no frame at all,
before each open and each close.

A word that streams into a long message still takes about 9 ms of the main
thread, most of it SwiftUI laying out the paragraph it lands in. One frame
can be late for it while a panel moves.

Older figures, from before the sidebar was UIKit's: holding the full rate
(rule 6) took the settle from 27% of frames over 12.5 ms to none of 2,308.
