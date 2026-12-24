# iOS: motion at 120 Hz

The iPhone's ProMotion display refreshes up to 120 times a second, so a
frame has 8.3 ms. What moves under a finger (the panels: the thread list,
the thread, the machine's side) has to make every one of them. These are the
rules that keep it there, and how to check. After them come the rules for
what lands, leaves and unfolds in a thread.

## The rules

1. **Opt in.** `CADisableMinimumFrameDurationOnPhone` is set in
   `ios/project.yml`. Without it Core Animation does not give an iPhone app
   more than 60 Hz for its display links and its own animations.

2. **A value that changes every frame is read only by what it moves.**
   `PanelTransition` moves both sides of the thread, its history and its
   machine: it drives the blur, a side's transform and its opacities
   directly from `PanelSpring`. SwiftUI only hears when a side becomes
   visible, has settled, or is gone. What moves at the machine is in
   `MachineMotion.rows`, read only by the small views that place a row, a
   page or the glass; which row is open is a value of its own.

   The same goes for a value that changes once, in the middle of a motion.
   Setting an environment value visits every view below it: 10 ms for a
   thread, on the swipe's first frame.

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

   The glass over the machine's work (`MachineGlass`) is the same filter:
   what changes per frame is its mask, a column one point wide that says
   how soft each height is. So is the glass over a diff (`FocusGlass`). Its
   radius is about twice as soft as the same number in a browser's
   `blur()`: halve a design's.

4. **Give Core Animation the outline.** A `.shadow` on a view makes the GPU
   draw that view off screen, every frame it moves, to find its edge. Draw
   it from a `shadowPath`, or do without: neither side of the thread has
   a shadow.

5. **What loops forever runs in Core Animation.** A SwiftUI
   `phaseAnimator`/`keyframeAnimator` that repeats updates the view graph on
   the main thread every frame it is on screen, so a swipe shares the main
   thread with a dot. The pulsing dot, the thinking shimmer and the status
   mark are repeating `CAAnimation`s (`DesignSystem/Motion/Loops.swift`,
   `StatusMarkView`): set up once, then no work per frame. A new looping
   indicator goes there too. Nothing loops while a thread is at rest.

6. **Ask for the full rate only while a panel moves.** Core Animation lowers
   the rate as an animation slows, so a settle used to finish at 60 Hz.
   `PanelTransition` asks for the display's maximum for its spring and
   fades, and `Frames` does for what folds, parts or grows. Each stops its
   display link once everything has settled.

7. **Small and slow things stay slow, at an exact rate.** The status mark is
   twelve drawings a second and twenty-four while it bends, so its
   animations ask for exactly 24 Hz. Never ask for a range such as 30–60:
   the display runs at one rate for everything on it, and to suit both that
   range and a panel's 80–120 it fell to 40, for the whole app, whenever one
   mark was moving. `CAFrameRateRange.full` and `.exactly(_:)` in
   `FrameRate.swift` are the only rates to use.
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

## What lands, leaves and unfolds

How a thread reads is decision
[0034](../decisions/0034-ios-thread-as-a-story.md); the times and curves are
in `DesignSystem/Motion/Motion.swift`.

10. **Out, then in.** What gives way is gone before what replaces it
    shows: marks (`.swap`), words (`.words`, out of focus and back), rows
    and whole pages. Two
    sentences over each other can be read as neither. What fits itself to
    its words, as the header's glass does, takes its new width between the
    two (`Motion.refit`, `.fittedWords`), so its edge never passes through
    a word.

11. **A row is uncovered, not laid over.** The rows below are still making
    room when a new one lands, so `.rise` shows only as much of it as they
    have left free.

12. **What unfolds is a blind.** `Blind` for rows, `folded(to:)` for words.
    Layout takes the new height at once and only the drawing moves. A
    height that grows with every frame lays out the page with every frame,
    and is news each time to a page that follows its end. The exception is
    what a pinch can hold half-way, a thread's sentences and runs:
    `Unfold` is as tall as `Folding` has it in every frame, and the page is
    held meanwhile (`ScrollHold`).

13. **A page with a scroll view in it never moves.** The system makes the
    soft edge under the header anew when such a page comes to rest, and the
    words there flash. When pages change, the bars stay and the new page's
    content rises inside it. The change is told to the page by
    `Transaction.turnsPage` and not by an animation: that would reach the
    page's own layout too, and it would open short of its end.

14. **What arrives needs an id of its own.** A row that gets new content
    under its old id does not land; it only changes.

15. **A spring that bounces is for size and place.** Colour and opacity
    take a plain curve.

16. **The machine's rows follow a few numbers, and none is swapped.** Which
    row is open, how far, how much of the page it has, whether the screen
    is turned or in the user's hands: `MachineRows` works out every place
    from them, each a damped value that can be turned round on its way.
    With Reduce Motion they are where they belong at once
    ([decision 0037](../decisions/0037-ios-one-line.md)).

17. **A sheet is the page going soft, then words.** `glassSheet`, not
    `.sheet`: the page behind stays where it is, and its words come once it
    is out of focus. It is pulled down to leave (`VerticalPan`), which the
    scroll views on it give way to only at their top. Not while something
    typed on it is being sent (`staysUp`), and not where a pull asks for news
    (`pulledForNews`). Pages of a sheet change places (`.words`): a push
    draws both through each other.

## What SwiftUI does not tell

Each of these was a bug in the thread screen first.

- **Geometry.** `onGeometryChange` and `onScrollGeometryChange` fire at
  most about twice a frame, and can report a layout that never showed;
  `onChange` runs before its update is laid out. `FollowingScroll` keeps
  each row's `GeometryProxy` and asks it once the frame is done.
- **Its animated scroll** puts the page at the goal at once and only draws
  the way there. A lazy stack goes by where the page is and drops rows
  that still show. So the page glides on a display link of its own.
- **A lazy stack's place.** It holds when up to fifteen or so rows land
  above, and is lost past that. `scrollTo` a row that was not laid out
  lands near it: ask again once it is.
- **Rows of a lazy stack without a height.** With a few dozen of them and
  VoiceOver or a test reading the page, SwiftUI lays the stack out for
  ever and the app hangs. Rows that come and go by the dozen instead move
  the page for a frame. So a row that can be folded keeps its place in the
  stack, with all its parts in it, and only its height changes.
- **The last row of a lazy stack** is laid out for VoiceOver wherever the page
  is. When it stands just past what the stack keeps, SwiftUI measures it,
  drops it and guesses its place again, and the app hangs. What is always
  last goes under the stack, in a plain one around both.
- **A representable's `animatableData`** is not asked for: its value jumps to
  the end. Give it to an `Animatable` view that holds the representable.
- **A scroll view moved between two frames** is drawn there before its rows
  are laid out for it. Move it once a frame, from the display link, along
  with the heights.
- **`accessibilityHidden` in a `safeAreaBar`** does nothing: VoiceOver finds
  the button all the same. Take away what must not be found.
- **What VoiceOver reads** is in the `accessibilityElements` of the hosting
  view, and not in the order a UI test prints. They are empty until something
  asks for them, such as a UI test. Views that come one by one are read in the
  order they came: give them an `accessibilitySortPriority`.
- **`accessibilityHidden` on something without words** (a line, an empty
  stack) makes it a stop without a name. `accessibilityElement(children:
  .contain)` does not.
- **A transition with an animation of its own**
  (`AnyTransition.animation(_:)`) plays it also when the change is not
  animated.
- **What leaves a `ZStack`** is drawn under what stays, and no longer counts
  towards its size.
- **A `ZStack`** is as wide as its widest child, and hands that width to
  the others. What is bigger than the page goes in an overlay.
- **A button's release** eases its place along with its scale. One that
  moves when it is tapped needs `.geometryGroup()` around it.
- **A display link's first tick** after the main thread was busy carries
  the whole wait in its step, and the animation is over before it was
  seen. Cap the step (1/30 s).

## What a Live Activity does

iOS draws and moves it, from pictures of two states, for two seconds at
most and at a rate of its own choosing: nothing loops, and the app is not
asked. Each of these was a fault in a recording first
(`ios/Widget/LiveParts.swift`, decision
[0036](../decisions/0036-ios-live-activity.md)).

- **A view is known again** only by an identity that is a string or a
  number. Any other counts as new with every update.
- **Text cut elsewhere is new text.** A title that shares its line with
  words that change keeps a width of its own.
- **A line that comes or goes** makes iOS fade the old words through the
  new. Each has its place even when empty.
- **A place that gets smaller** cuts what leaves to its new size in the
  first frame, at full strength: half a button, or "cic" of "Decide". So
  each form has one size in every state: the card, both parts of the open
  island, and the small one's right side.
- **Another arrangement** (a row more, a title less) is swapped as a whole.
  Left to iOS, its parts cross, or come one after another.
- **What leaves by `.identity`** beside an `.animation` is faded all the
  same, slowly. Swap the two as one view.
- **A running clock** fades into itself unless it is replaced outright.
- **The outermost view of an island's region** must stay the same; a change
  right there fades the region whole.
- **Reduce Motion** is the app's to heed: with `.animation(nil, …)` iOS
  still fades. Only a view with no animation at all is replaced at once.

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
