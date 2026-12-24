# 0024 The iOS machine panel: one screen frame that never moves, and the app owns every touch on it

Date: 2026-12-07. Status: provisional (the agent that built step 1).
How the panel looks, and that its frame never moves, was replaced by
[0035](0035-ios-machine-is-a-block.md) on 2026-12-16, and that by
[0037](0037-ios-one-line.md). The camera, who owns
the touches and what is sent to the machine stand.

The owner asked for the machine panel to be redone, because the desktop
was too small to read or hit and taking control was missing half of a
mouse and a keyboard. The design is
[`docs/history/specs/ios-machine-deck.md`](../history/specs/ios-machine-deck.md) and its
pictures. This is what was built of it (step 1, upright), what was
decided while building, and what was left.

## What was seen first

In the app as it was, on an iPhone 17 Pro:

- the desktop (1280 × 800) was drawn 362 pt wide and could not be zoomed,
  so a button on it was 9 pt and text under 4 pt;
- in control the web view took the touches itself. noVNC turns a touch
  into a left click where the finger lands: no hover, no right click, no
  drag, no scroll, and the finger hid the target;
- the screen changed size between watching, control and typing, and the
  panel moved when the keyboard came up;
- text went through a visible field, so it was seen twice, and a cleared
  field could not delete what had been sent;
- a sideways drag on the screen was either the panel's swipe or the
  page's, depending on where it began.

Checked before building, not assumed:

- The live view is noVNC 1.3.0. Its `RFB` object has no public call that
  sends a pointer event; the page's own handlers call the private
  `_sendMouse(x, y, mask)`, which takes the canvas's CSS pixels, divides
  by `_display.scale` and sends nothing unless connected and not
  view-only. The app calls the same function with the same guard.
- Driven that way noVNC draws no cursor: it draws one only from its own
  mouse and touch handlers. The app draws the pointer.
- A VNC server takes button masks, so right click (mask 4), a held left
  button and wheel steps (masks 8 to 64, 50 px a notch as noVNC counts
  them) need nothing new from the backend.

## The decision

1. **The top is the machine, the bottom is the user's hands.** The screen
   has one frame (16:15, 8 pt from the sides) at one place in every
   state. Under it: the terminal and Take control while watching, a key
   row and a trackpad in control, the keyboard in the trackpad's place
   when typing. One formula gives the frame's height in every state, so
   on a phone too short for it the frame is shorter while watching too,
   and nothing above the key row ever moves.
2. **The screen is seen through a camera.** A zoom and a centre
   (`ScreenCamera`, a value with no view in it, with its own tests), held
   so the frame never shows past the desktop's edge. Three stops: Fit,
   Fill (where watching opens) and Close (where control opens). Pinch,
   drag, a double tap and a map button move it; in control it follows the
   pointer.
3. **The web view never takes a touch.** `CameraStage` owns every touch
   on the frame and the trackpad owns every touch under it. What reaches
   the machine is what the app decides to send through `LiveViewRemote`:
   a pointer position, a button, a wheel step, a key. The page still has
   no way to call the app, and the other rules at the top of
   `LiveViewScreen.swift` stand as they were.
4. **A trackpad, not a finger on the glass.** A slide moves the pointer
   (1.2 pt on the screen for each point of slide, at any zoom), a tap
   clicks, two fingers scroll, a hold then a slide drags, and two keys
   click and right-click.
   A tap on the screen still clicks where it lands. The app draws the
   pointer in the user's amber with a "You" tag. The tag is a filled
   amber plate, which makes it a fifth exception to decision 0023's
   closed list of four: it is added to section 4 of `ios-colour.md`.
5. **Keys go straight to the machine.** The key row is fixed (esc, tab,
   ctrl, ⌥, ⇧, return, one arrow key that opens a pad, the keyboard key).
   The system keyboard writes into a field that is never shown and never
   holds a character, so nothing is seen twice and Backspace always
   reaches the machine. Modifiers latch for one key.
6. **The terminal comes in front, and the screen stays live.** A tap on
   the dock puts the terminal in the frame's place, with its key row
   where the machine's sits. The screen becomes a 64 × 40 tile in the
   terminal's bar: the same view moved, never a second page, since a
   second page would be a second connection. The terminal pane stays
   mounted while the user's hands are on the screen, so its session is
   not reopened.
7. **The header says who is driving,** and Hand back lives there. The
   machine's name leaves the header and the status line under the screen
   is gone. The watching bar holds only Take control: the back button and
   the swipe are the ways out.
8. **Both terminal sentences stay in the dock.** The spec offers to show
   the second only where typing is possible; that is the owner's call
   and was not confirmed, so the dock says both.

## What was given up

- **Swiping back from the screen.** A sideways drag that begins on the
  frame pans the camera, and one on the trackpad moves the pointer. The
  back button, and a swipe begun anywhere else, still leave.
- **The page's own cursor.** The pointer is the app's drawing of where it
  last sent the pointer, not what the machine reports. If something on
  the machine moves the pointer, the drawing is wrong until the user
  moves it again.
- **Composed text.** The hidden field stays empty by refusing every
  insertion after reporting it. An input method that composes (Chinese,
  Japanese, Korean) was not tried and should be expected not to work.
- **Private noVNC calls.** `_sendMouse` and `_display.scale` are not
  public. Each call checks they exist and does nothing otherwise; a
  sandbox image with a different noVNC needs the check redone. Both
  images were read: the Debian dev image and the Ubuntu 24.04 sandbox
  image install `novnc 1:1.3.0-2`, with `_sendMouse` and `_display` as
  the app uses them.
- **The trackpad's exact height.** The spec asks for the keyboard's
  height. It fills what is under the key row instead, which is the same
  rectangle to within a few points, and the room kept for the keyboard is
  the tallest the machine's keyboard has been (302 pt until it has
  shown).

## What was not done

- Sideways mode and following the agent are later steps (pictures 08 to
  11). The full-screen button in picture 01 arrives with them.
- Not run on a phone: the keyboard's real height, the one-time-code bar
  over it, and how the trackpad feels were seen only in the simulator.
  Not run against Daytona: the machine was the local stack's, its live
  view on a loopback address.
- Two things were worked around rather than fixed, on iOS 26.5. SwiftUI,
  clipping a screen piece by piece, lost the pointer's arrow near the
  frame's bottom edge, so the screen is composited as one layer before
  its corners are cut. And UIKit hands the keyboard back to a terminal
  that lost it while a view above it stopped taking touches, so a
  terminal that takes no touches refuses the keyboard.
- Smaller things left as they are: a tap on the screen during the half second
  of a camera move lands where the camera is going, not where the
  picture is; with Reduce Motion the lower half still moves, in 0.2 s,
  rather than only cross-fading; with VoiceOver on, the screen is not a
  direct-touch area, so a tap on it does not click (the trackpad's
  actions do); the gap between the key row and the keyboard is 4 pt, not
  8, so that the 16:15 frame fits a 402 × 874 phone.

## How it was checked

- `-demoScene machine`, `machine-control` and `terminal` were shot in the
  simulator (iPhone 17 Pro, iOS 26.5) and compared with pictures 01, 02
  and 05: the frame is at the same place and size in all three.
- By hand in the simulator: pinch, drag, double tap and the map while
  watching; a slide, a tap on the screen and the camera following in
  control; the arrow pad; the keyboard up and down with nothing above the
  key row moving; the terminal in front, the tile, and back, with the
  keyboard staying down afterwards; Hand back.
- The page functions `LiveViewRemote` runs, pasted into a browser on the
  dev image's noVNC page at a canvas scale of 0.8: the machine's pointer
  went to the exact pixel asked for (`xdotool getmouselocation`), and
  `xev` on the machine saw a left click, a right click (button 3), one
  wheel step, a drag with the button held and its release at the end
  point, then `Hello, World!` once and in order, Backspace, a capital
  from ⇧ and ctrl with `a`.
- Through the app, in the simulator, against a machine on the local
  stack (`scripts/mac-dev-up.sh`), each read back on the machine and not
  from the app's drawing. A page in the machine's browser wrote every
  pointer and key event it got into its window title, read with
  `xdotool`; who held control was read from the VNC server
  (`x11vnc -query viewonly`), and whether the page was the same one from
  the server's client socket.
  - Watching: drag, pinch, the map and a double tap moved the camera and
    the machine saw nothing. A pinch stretched the picture, then it was
    laid out sharp at the new zoom.
  - In control: a slide of 100 by 50 pt moved the machine's pointer 160
    by 80 px to the pixel; a tap, Click and Right click, three wheel
    steps, a drag with the button held from press to release, and a tap
    on the screen all arrived where the app drew them. A drag or pinch on
    the screen moved only the camera.
  - Keys: `Hello, World!` once and in order, Backspace, a capital from ⇧
    and the next letter plain, ctrl with `a` selecting all, and a held
    arrow stepping the caret ten times a second until released.
  - The terminal in front: the tile kept showing the desktop change every
    second, and going there and back kept the one connection.
  - Control: Hand back from the header and leaving the panel each left
    the machine view-only, and after the app was killed while driving and
    started again the agent had control. Control given back or taken
    from another device (the command-line client) changed the header
    within two seconds.
  - noVNC draws no cursor when driven this way, so the app's pointer is
    the only one on the screen. The screen composited as one layer shows
    the web view, and the arrow at the frame's bottom edge.
- That run found three things, fixed here.
  - `FullScreenStage` took the safe area's height for the screen's, so
    the keyboard's height came out short by the top and bottom insets.
    Only "is it up" was read before this step; the machine panel, laid
    out by that height, lost 96 pt while typing.
  - The machine panel, now as tall as the screen under the keyboard,
    made the stack it sits in that tall, and the thread's composer was
    laid out under the keyboard. The panel now takes the stage's height
    in the layout and draws past it.
  - `MachineController` kept "this visit asked for control" after
    another device had handed back. Control taken elsewhere afterwards
    then drove from this phone with no ask. The ask now ends when the
    backend says the agent has it again.
- `-demoScene machine-elsewhere` (control held from another device) was
  added and matches picture 07.
- 15 tests of the camera's arithmetic; the 50 tests of the
  `NanodeAppTests` scheme pass, and the app builds with no warnings of
  its own.
- A search of the new code finds no colour, shadow, blur or gradient
  written outside `DesignSystem`.
