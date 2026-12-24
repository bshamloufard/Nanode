# Spec: the machine panel, redone as "Deck"

> Replaced on 2026-12-16, except for the camera and the input, by
> [decision 0035](../../decisions/0035-ios-machine-is-a-block.md). Kept for
> the record.

A redesign of the iOS app's machine panel (watching the agent's desktop,
taking control of it, and the terminal). One implementer, then a second
agent reviews. The pictures in
[`ios-machine-deck/`](ios-machine-deck/) are the design: read each one
before writing code, and again when checking your work. Where a picture
and this text disagree, this text wins; say so in your report.

Read first: [`docs/ios-colour.md`](../../ios/colour.md) (the colour rules
bind everything here), `docs/decisions/0022-ios-app-architecture.md`,
`docs/ios-handoff.md` sections 6 (Terminal, Desktop) and 8 (items 1 to
3, 6 and 7), and the code this replaces:
`ios/App/Screens/Machine/MachinePanel.swift`, `LiveViewScreen.swift`,
`TerminalPane.swift`, and `MachineHost` / `MachineScreen` in
`ios/App/Screens/Root/PanelNavigator.swift`.

## Why

Measured on an iPhone 17 Pro (402 × 874 pt) in the app as it is:

- The desktop (1280 × 800) is drawn 362 pt wide, 0.28×. A 32 px button
  is 9 pt and body text is under 4 pt. There is no zoom. The screen gets
  a quarter of the display.
- In control there is no right click, no drag, no Return and no Shift.
  Six of the nine keys fit; the rest scroll off the edge.
- Typing goes through a separate text field, so what is typed is seen
  twice and a cleared field cannot delete what was already sent.
- A finger on a 9 pt target hides it.
- There are three ways out (the back button, "Back to thread", the
  swipe) and the one button that matters, Hand back, shares a row with
  a caption.

## The idea

**The top is the machine, the bottom is your hands.** The screen has one
frame that never moves or resizes. Everything under it changes with what
the user is doing: the terminal while watching, a trackpad or the
keyboard while in control. The trackpad takes exactly the keyboard's
footprint, so nothing jumps when the keyboard comes up. The header says
who is driving, and Hand back lives there.

| Picture | State |
| --- | --- |
| `01-watching.png` | Watching: screen, terminal dock, Take control |
| `02-pointing.png` | In control: key row and trackpad |
| `03-typing.png` | In control: key row and the system keyboard |
| `04-arrow-key.png` | In control: the arrow key held |
| `05-terminal-in-front.png` | The terminal in the screen's place |
| `06-waking.png` | No screen yet |
| `07-held-elsewhere.png` | Control held from another device or visit |
| `08` to `11` | Sideways. **Step 2, not this spec's first delivery** |

The pictures are 2× renders of an HTML mock, so type and icons are close
to the app's but not pixel-exact. Use the app's tokens and components,
not measurements taken off the picture, wherever one exists. The
desktop's content (a shop's cart, a sign-in page) is only an example.

## What

Sizes are for 402 × 874 with a 62 pt top and 34 pt bottom safe area.
Tokens are named where one applies; use them.

### 1. Layout

- **Header**: the app's `ScreenHeader`, unchanged in position.
- **Screen frame**: `Layout.sheetInset` (8) from each side, 8 under the
  header, **16:15** (386 × 362). `Radius.card`, clipped, `.outlined(in:
  focused:)` as today: a hairline, or the 2 pt amber ring while the
  user's input goes to the screen. It holds the camera (section 3), the
  messages of `MachineScreenMessage`, or the sample screen.
- **Lower half**: starts 8 under the frame. One of:
  - watching: the terminal dock, then the bottom bar;
  - in control, pointing: the key row (44), 8, the trackpad;
  - in control, typing: the key row (44), 8, the system keyboard;
  - terminal in front: see section 7.
- The frame must be the same size in pointing and typing. On a phone too
  short for 16:15 plus the key row plus the keyboard, the frame is
  shorter in every in-control state, not only when the keyboard is up.
  The trackpad's height is the keyboard's height: measure it the first
  time it shows and use 302 pt above the safe area until then.
- The screen no longer shrinks for the keyboard and the status line
  under the screen is gone (its words move to the header).

### 2. Header: who is driving

The title line is a `StatusDot` (8 pt, pulsing as today) and the state in
`.rowTitle` semibold; under it one line in the header-status type
(`.caption` medium, `Palette.textSecondary`, no chevron, not a control).
`ScreenHeader` needs a small extension for this (a tone for the title and
a plain detail line); do not fork it. The machine's name and spec leave
the header.

First match wins:

| When | Dot | Title | Detail |
| --- | --- | --- | --- |
| `view.handBackPending` | user | Handing back… | Nanode keeps trying |
| user holds, not taken here | user | In control from elsewhere | Hand back, or continue here |
| user holds, screen not connected | user | You're in control | The screen isn't showing |
| in control | user | You're in control | The agent sees this too |
| agent holds, screen showing | `state.tone` | Agent is driving | `state.detail` |
| otherwise | `state.tone` | `state.statusText` | `state.detail` |

Offline: the detail line reads "Offline" and the screen dims as today.

Trailing control:

- watching: nothing (`HeaderSpacer`). The full-screen button in
  `01-watching.png` arrives with step 2;
- in control: **Hand back**, `.action(.primary)` with `BusyLabel`. It is
  the one primary on the screen and there is no bottom bar in control;
- held elsewhere, or held without a screen: nothing; `heldBar` stays as
  it is (Continue, Hand back).

The watching bar is a `floatingBar` holding only **Take control**
(primary, full width, disabled as `canTakeControl` says today). "Back to
thread" and "Swipe right to return" are removed: the back button and the
swipe remain.

### 3. The camera

The desktop is shown through a camera: a zoom and a centre, clamped so
the frame never shows past the desktop's edge (except at Fit, which
letterboxes on `Palette.card`).

- Zoom runs from **Fit** (frame width / 1280, 0.30×) to **1.0×**. Two
  stops matter: **Fill** (frame height / 800, 0.45×: the whole height,
  pan sideways) and **Close** (0.75×).
- Watching opens at Fill, centred. Taking control animates to Close,
  centred on the pointer. Handing back returns to Fill.
- Pinch zooms about the fingers. A one-finger drag on the screen pans.
  Watching, a double tap toggles Fill and Close at the point.
- **The map**: whenever part of the desktop is off-frame, a 64 × 40
  button sits 10 pt inside the frame's bottom-left corner:
  `Palette.raised`, `Radius.inset`, `Elevation.bar`, with a 1.5 pt
  `Palette.text` outline of what the frame shows. A tap goes to Fit;
  at Fit it is hidden. Label: "Show the whole screen".
- While the user moves the pointer (section 5), the camera pans to keep
  it at least 24 pt inside the frame.
- Camera moves animate with the app's `Motion`; with Reduce Motion they
  cut.

Make the camera's arithmetic a small value type with no views in it
(zoom and centre clamping, view point ↔ desktop point, the follow rule)
and unit-test it in `ios/AppTests`.

Suggested build: a clipped container that sizes its content to
1280z × 800z and offsets it. The content is the live web view or the
demo's `SampleMachineScreen`, so the demo scenes exercise the same
camera. A layer transform on a `WKWebView` is soft when scaled up, and
resizing it on every frame of a pinch makes the page lay out each time:
transform during the gesture, then set the real size when it ends.

### 4. The screen takes touches through the app, not the page

Today `LiveViewScreen` turns the web view's own touch handling on while
in control. That ends: **the web view never takes touches**
(`isUserInteractionEnabled` stays false; `interactive` only drives
`setViewOnly`). The app's gesture layer over the frame owns every touch
and sends the machine pointer events through `LiveViewRemote`. Nothing
else about the web view's lock-down changes (section "What it must not
break").

`LiveViewRemote` gains, beside the keys:

- `movePointer(to:)`, `button(_:down:)` for left and right, a `click`
  built from them, and `scroll(dx:dy:)`, all in desktop pixels;
- a `shift` key (`XK_Shift_L`, `ShiftLeft`), a modifier like the others.

Moves are frequent: keep only the newest one waiting, so a slow page
never plays back a queue of old positions. Buttons and scrolls are never
dropped and stay in order with keys.

How the page is reached is yours to settle against the noVNC the sandbox
image installs (`apt-get install novnc` on Ubuntu 24.04 in
`images/sandbox/Dockerfile`; believed to be 1.3.0, check with `dpkg -s
novnc` and read `/usr/share/novnc/core/rfb.js` there). In 1.3.0:

- the canvas listens for `mousedown`, `mouseup`, `mousemove` and `wheel`
  and does not check `isTrusted`, so dispatched events drive it. The
  position is `clientX/Y` against the canvas's box, the button is
  `1 << ev.button`, a wheel step is 50 px of delta, and moves are sent
  at most every 17 ms;
- `mousedown` takes a mouse capture through noVNC's own `setCapture`
  (`core/util/events.js`), and the handler stops propagation: read that
  file and make sure the matching up releases it;
- the alternative is the private `_sendMouse` and friends. Either way
  put it behind one prelude function, as `keys()` is, so a version
  change is one edit.

In control, on the screen itself: a tap moves the pointer there and
clicks; two quick taps are two clicks; drags and pinches still move the
camera. Dragging something on the machine is done from the trackpad.

### 5. The trackpad (`02-pointing.png`)

Under the key row, `Layout.sheetInset` from each side, `Palette.card`,
`Radius.card`, hairline.

- Slide to move the pointer (relative, like a laptop's; a gain of about
  1.6 desktop px per point at Close, scaled so a full swipe crosses the
  frame at any zoom, then tune by hand).
- Tap to click. Two fingers to scroll. Hold, then drag, to drag: the
  button goes down after 0.3 s with a haptic and up on lift.
- A bottom row inside it (`Layout.barInset`, 52 high, `Radius.row`,
  `Palette.fill`, pressed = lighter neutral): **Click**, **Right
  click**, and a terminal key that brings the terminal in front. Holding
  Click holds the left button, so one thumb can hold while the other
  slides.
- The legend in the middle ("Slide to move · tap to click", "Two fingers
  to scroll · hold, then drag", `.callout`, `Palette.textTertiary`,
  under a pointer glyph in `Palette.textFaint`) fades out after the
  first move of a visit.
- The app keeps the pointer's position and draws it over the screen: the
  arrow in the user's amber with a "You" tag, as in the pictures. It
  starts at the camera's centre. Check whether noVNC also draws the
  desktop's own cursor when it is driven this way; if it does, keep
  noVNC's (its shape says text, link, resize) and put only the tag
  beside it.
- VoiceOver: the trackpad is one element, "Trackpad", with actions for
  click and right click; the screen frame stays directly touchable.

### 6. The key row, the arrow key, and typing

**The row** is fixed: equal-width keys across the screen's width with
6 pt gaps, never scrolling. `KeyCap` gains a flexible-width form (it is
50 pt minimum today); height 36, hit height 44, `Radius.inset`,
latched = `Palette.text` fill, as now.

- Machine: `esc` `tab` `ctrl` `⌥` `⇧` `return` arrows keyboard.
- Terminal: `esc` `tab` `ctrl` arrows `|` `/` `~` `-` paste.

`ctrl`, `⌥` and `⇧` latch until the next key, as today. `⌘` leaves the
row (Super does nothing under openbox); keep it in the enum.

**The arrow key** (`04-arrow-key.png`) replaces four keys. Touch it and a
108 × 108 pad appears above it (`Palette.raised`, hairline,
`Elevation.bar`, four chevrons); slide towards a direction and that
arrow is sent, its chevron on a `Palette.text` disc; hold to repeat
(after 0.4 s, ten a second); lift to end. Latched modifiers go with
every arrow of the hold and clear on lift. To VoiceOver it is four
actions (up, down, left, right) on one element.

**Typing** (`03-typing.png`): the keyboard key shows and hides the system
keyboard. There is no visible text field. Keys go straight to the
machine through an invisible input that keeps itself empty: every
insertion is sent (`remote.type`), every backspace is sent as Backspace
even when nothing was typed this visit, Return is Return. A `UITextField`
subclass does this (`deleteBackward` is called on an empty field).
Autocorrection and capitalisation stay off. Give it the one-time-code
content type so a code that arrives by Messages is offered above the
keyboard, and check on a device that it is.

The keyboard key is lit (`isOn`) while the keyboard is up. Losing
control, leaving the panel or the app going inactive drops the keyboard
and anything still queued (`cancelTyping`), as today.

### 7. The terminal

**Docked** (`01-watching.png`): `TerminalPane` compact, as it is, in the
lower half above the bar. A tap on it or on its expand button brings it
in front.

**In front** (`05-terminal-in-front.png`): the pane takes the screen
frame's place; the terminal's key row (now the fixed row above, with
paste as its last key and no separate keyboard button) sits where the
machine's key row sits, and the keyboard below. The header does not
change, so Hand back is still there if the user holds control.

The screen does not go away: it becomes a **live 64 × 40 tile** in the
pane's top bar, where the collapse button was (`Radius.inset`, hairline,
camera at Fit). A tap on it puts the screen back. Label: "The screen,
live. Brings the screen back". It is the same view moved and resized,
never a second web view: a second page would be a second connection.

**The sentence.** Handoff 8 wants, wherever a terminal is open, words to
the effect that the agent can see what is typed, and in the agent's
terminal that a program left running blocks the agent's next command.
This design says "Runs as the agent's user, so the agent sees what you
type." in both places, and "A program left running here blocks the
agent's next command." where typing is possible (in front). The dock
cannot be typed into. **This shortening is the owner's call**: if it has
not been confirmed when you start, keep both sentences in the dock too.

Everything else in `TerminalPane` stays: the switcher and "New
terminal", the phase overlays, the paste confirmation, link
confirmation.

### 8. Motion and feedback

- Take control: the ring arrives, the camera moves to Close, and the
  lower half cross-fades from the dock to the key row and trackpad with
  the existing `Motion.arrive`. Hand back reverses it.
- Trackpad ↔ keyboard: the trackpad fades as the keyboard rises over the
  same rectangle. Nothing above it moves.
- Haptics: a light tap when a drag's button goes down, when a modifier
  latches, and when control arrives.
- Reduce Motion: cross-fades only.

### 9. Colour

Nothing here adds a hue. Grey surfaces; amber only as the focus ring,
the "You" pointer and the header's dot; blue only as the agent's dot.
No glass except the navigation layer (the header's buttons, the floating
bar). Pressed, selected and latched are lighter neutrals. Disabled is a
colour, not an opacity.

## Steps

1. **Upright Deck**: everything above. This is the delivery.
2. **Sideways** (`08` to `11`): lift the portrait lock in
   `ios/project.yml` for this panel only; the same parts rearranged
   (keys under the left thumb, a thumb trackpad under the right, the
   whole desktop between). Its own spec when step 1 has shipped.
3. **Follow the agent**: the app only learns where the agent pointed
   from `tool_call` events on the `pixels` channel, so a camera that
   follows the agent and a drawn agent pointer are a later, separate
   piece. Do not fake either.

## How we will know it works

Build and run in the simulator, and check your own work with
screenshots against the pictures before reporting.

1. `-demoScene machine`, `machine-control` and `terminal` each match
   their picture in layout: the frame at the same place and size in all
   three, the header's words, the bar. Screenshots of each go in the
   report.
2. Against the local stack with a real machine: pinch, pan and the map
   work while watching; after Take control (the warning first, once a
   visit) a slide on the trackpad moves the machine's pointer, a tap
   clicks, Right click opens a context menu, two fingers scroll a page,
   hold-then-drag moves a window, and a tap on the screen clicks where
   it landed. Each is confirmed on the machine (`xdotool
   getmouselocation`, or the page reacting), not by the app's own
   drawing.
3. Typing `Hello, World!` into a text box on the machine arrives exactly
   once and in order; Backspace deletes on the machine with nothing left
   in the app; `⇧` then a letter gives a capital; `ctrl` then `a`
   selects all; the arrow key held repeats.
4. The keyboard coming up and going down moves nothing above the key
   row.
5. The terminal in front shows the live tile, the tile updates, and a
   tap on it returns the screen without the page reloading (no
   "Opening the screen…" in between).
6. Hand back from the header returns control; the header follows what
   the backend says, not what was asked; leaving the panel hands back
   as today.
7. VoiceOver reaches every control with a label, and Dynamic Type at
   the largest size clips no label in the header or the bars.
8. The camera's unit tests pass, with the app's existing tests.

## What it must not break

- **The live view's rules** (handoff 8.3, the comment at the top of
  `LiveViewScreen.swift`): non-persistent store, one page, the origin
  rule list, no script message handler, the URL never logged or stored,
  torn down with the view. The page still cannot call the app.
- **Control is what the backend says** (`desktop.state`), never what was
  asked. The keepalive while holding, handing back on leaving, and
  `handBackPending` all stay.
- **The warning sheet** before the first Take control of a visit, and
  before Continue.
- **The privacy cover** while the app is not active.
- **The colour rules** of `docs/ios-colour.md`.
- The terminal's own rules (handoff 8 items 6 and 7): the emulator
  answers no query, paste is confirmed over three lines or 4096 bytes.
- The exit tests of phases C and D.

## Decisions taken here that the owner may reverse

- `⌘` is off the key row; `⇧` and `return` are on it.
- The machine's name and spec are no longer in this panel's header.
- "Back to thread" is gone from the bar.
- The terminal's sentence is shortened in the dock (section 7).
- The screen frame is 16:15, taller than the desktop's 16:10, so that
  Fill shows the whole height at 0.45× instead of the whole width at
  0.30×.

Record what ships in a decision record (`docs/decisions/0024-…`), and
bring `docs/ios-handoff.md` section 6 in line with it.
