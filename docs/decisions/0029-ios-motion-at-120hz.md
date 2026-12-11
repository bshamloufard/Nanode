# 0029 The iOS app's motion at 120 Hz: per-frame values read only by what moves, shadows from outlines, loops in Core Animation

Date: 2026-12-11. Status: provisional (the agent that built it), measured
on an iPhone 18 Pro.

The owner found the thread list's swipe choppy. Measured on the phone,
the app drew 58–60 frames a second while swiping, on a 120 Hz display,
and spent about 70% of a core doing it.

## What was decided

- **The app opts in to ProMotion** (`CADisableMinimumFrameDurationOnPhone`).
- **The panels' positions are an observable that only the moving
  modifiers read** (`PanelMotion`). A drag no longer re-runs the
  navigator, the thread list's rows or the thread's timeline.
- **A moving panel's shadow is drawn from its outline** (`PanelShadow`,
  a `shadowPath`), not by `.shadow` on the panel, and its clip is a plain
  rounded rectangle: the GPU no longer draws the whole panel off screen,
  twice, each frame.
- **Indicators that loop forever are Core Animation animations**
  (`Loops.swift`): the pulsing dot, the ringing dot and the thinking
  shimmer look the same and cost the main thread nothing per frame.
- **The display is held at 80–120 Hz while a panel is dragged or
  settles** (`FullFrameRate`), and only then. Without it Core Animation
  let the settle's slow tail fall to 60 Hz.

The rules, the benchmark and the numbers: [`ios-motion.md`](../ios-motion.md).

## Left as it was

- The status marks' clock stays at 60 Hz (30 in Low Power Mode): the
  marks are small and slow (0027).
- The floating bars' and the toast's `.elevation` stay `.shadow`: they are
  small, and their glass makes an outline shadow a visible change.
- Liquid Glass controls are not grouped into `GlassEffectContainer`s. A
  frame takes 13–14 offscreen passes, mostly glass, but the GPU finishes
  in about 2 ms; grouping changes how near controls blend, so it waits for
  a reason.
