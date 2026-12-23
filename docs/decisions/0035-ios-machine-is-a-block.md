# 0035 The iOS machine page is its screen; the terminal is a line in a menu

Date: 2026-12-16. Status: replaced by [0037](0037-ios-one-line.md) on
2026-12-22: the block, its page and the terminal's sheet are gone. What
stands from the handoff, below, still stands.

The owner, on the machine's page:

> its whole aesthetic looks off to what we have … create literal visual
> art, something that makes sense that people will visually love,
> incorporate our design aesthetic how we animate, how we do padding,
> colors … it should feel a part of the app

Nothing was looked up for this one, as they asked. The camera, who owns the
touches and what is sent to the machine are decision
[0024](0024-ios-machine-deck.md)'s and did not change.

## What was wrong

The page was a control panel: a cropped desktop with a map over it, a
terminal under it with two sentences and a toolbar, and a bar with a white
button, three boxes as wide as the phone, one on the other. In control it
was eight loose keys and a grey card with three more. A pulsing dot in the
title said what was going on.

## What was decided

1. **The page is the machine's screen.** It faces the user, whole, from the
   moment the page opens. A tap brings the spot that was tapped near enough
   to read, and another shows the whole screen again.
2. **On, it is flat.** The screen has the hairline all imagery has, and
   nothing else round it. Who has the machine is in the words and the mark
   under it, or in the header and on the pointer while the user drives.
3. **Off, it is a block.** With nothing to show, the machine is a solid
   grey block in the style of the mark, lying on its back. Started, it gets
   up and turns to the user, its side closes as it does, and then its
   screen comes on. It moves only when something happened: driven, it goes
   to the top and the trackpad, a plain card, slides out from under it;
   held sideways, it rolls level and fills the phone.
4. **The page is laid out as a thread is.** The words lie on the page under
   the machine, left-aligned: the mark, what is happening, and one quieter
   line. In the composer's place is a bar of its shape, the words on the
   left and a round light button on the right, and it holds the one thing
   to do next.
5. **The terminal is not part of the page.** It is a sheet like Files and
   Tasks, opened by the last line of the thread's machine menu, or by "Open
   in terminal" on a command. People ask the agent; they do not type into a
   shell on a phone.
6. **A tap with two fingers on the trackpad is a right click.** The word
   for it stays on the pad.

## What the owner sent back

The first version stood at the logo's angle while the agent worked, came in
edge first as the page slid in, and had a trackpad that leaned under the
finger:

> idk feels too gimicky? like why would the screen be rotated to the point
> where we barely see it before pressing

Those went. The machine's shell was still on its back, a swipe away:

> I think the terminal is very gimmicky, I think like maybe have a place to
> open it and include it but it shouldn't be a main feature whatsoever if
> anything we can really just remove it

So the block has one face now, and nothing turns it round. Facing the user
it still leaned back 13°, to keep a strip of its side in sight in the
colour of whoever had it, and the trackpad had one too:

> why do we keep that white thing on the top and add it to the control as
> well when user takes control and sometimes it turns orange can we figure
> out either removing it, or figuring out something that looks nicer

The strip is gone, and with it the colours: it was a piece of the block
left over on a flat screen, and it said what the words already say. Looks are never
a reason to make the screen harder to read, and movement has to show the
user something they need.

## How it is built

- The block is drawn as the mark is, without perspective. A face seen that
  way is its picture put through an affine transform, so the web view
  itself stands on it, sharp, and takes touches where they land.
- A pose is one vector (`SlabPose`), so whatever interrupts a move, what is
  drawn is still a block.
- `MachineLayout` has every stance, `MachineStory` every word and the next
  thing to do. Both are pure and have tests.
- The terminal attaches only while its sheet (`TerminalSheet`) is up.

## What stands from the handoff

The warning before the first "Take control" of a visit, "in control" only
on the backend's word, no touches for the web view, the terminal's two
sentences whenever it is open, nothing of the desktop or the terminal in
the app switcher, and that looking at the page never starts a machine.

## Considered and not done

- **Removing the terminal.** The owner offered it. It costs a line in a
  menu, it is built, and it is the way out when a word to the agent will
  not do. If nobody opens it, it can go.
- **The little map of the desktop.** The camera follows the pointer, and
  the whole desktop is a tap away.
- **Another sign of who has the machine on the screen's edge** (a ring, a
  tint, a tag). The words are right under it.
- **A shadow or a reflection under the block.** The app has neither on its
  pages, and the side already says that it is solid.

## How it was checked

On the simulator (iPhone 17 Pro and iPhone 17e) with the demo's machine:
every stance, and the ways between them recorded and gone through frame by
frame; typing in the terminal and to the desktop; turning the (simulated)
phone sideways; with very large text, and with Reduce Motion.

## Left open

- The demo draws a sample desktop. The agent that built this has not seen a
  real one (the web view) on the block.
- On a phone the frame rate has not been measured, nor has a phone that is
  really held sideways been tried.
- Turning the phone while driving does nothing yet: the trackpad needs the
  upright page.
