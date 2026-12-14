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
   `PanelMotion` exposes the machine position to `MainPanelSlide`,
   `MachineSlide` and `Displaced`. SwiftUI only needs to know when the
   sidebar becomes visible or finishes closing. `SidebarTransition`
   drives the Metal backdrop, list transform and two opacity values
   directly from `SidebarMotion`.

   The sidebar opens with a drag across 70% of the screen. The list
   fades in over 250 ms once the drag reaches 35% of that distance.
   Holding a drag there lets the fade finish. The footer stays in place
   and fades out over 130 ms as closing begins. A new drag can interrupt
   the spring at any point. Only the list stretches past its resting
   position.

   `BackdropView` captures the thread and builds a Gaussian pyramid
   when opening. `Backdrop.metal` samples it at a different blur radius
   across the screen and scales the thread toward its centre. Closing
   refreshes the capture so a selected thread or a streamed update comes
   into focus. The texture is released when the sidebar closes.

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
   `FullFrameRate` holds 80–120 Hz for machine gestures and settling.
   `SidebarTransition` requests the display's maximum rate for its
   spring and fades. It stops the display link once those finish.

6. **Small and slow things stay slow.** The status marks' clock asks for
   60 Hz (30 in Low Power Mode). Timers that tick once a second use
   `TimelineView(.periodic(…, by: 1))`. Neither needs more.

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

These measurements predate the Metal sidebar. A temporary probe timed
each frame of the main panel's motion in the earlier sidebar benchmark.

| | Frames | Settle frames over 12.5 ms | App CPU per run |
|---|---|---|---|
| Before (Instruments, while swiping) | 58–60 a second | not measured | 7.18 s |
| Rules 1–2 | 120 a second while moving fast | 23%, p95 16.6 ms | 6.85 s |
| Rules 1–4 | the same | 27%: every frame of the slow tail at 60 Hz | 6.21 s |
| Rules 1–5 | 120 a second to the end | 0 of 2,308, p95 8.6 ms | 6.37 s |

Drag frames track the touches at 8.3 ms (median). A drag's first frame or
two, when the thread list is first drawn, can still take longer.
