# Spec: the app says it in blur, one line and words

The new look of the iOS app, built in five parts. The design (pictures,
films and a prototype) is the owner's and is not in this repository; what
has to outlast it is written here and in decision 0037.

## What must hold

1. **Blur means "not now".** What you turn to is sharp, the rest is soft.
2. **One line and two dots say what the agent is doing.** It is always the
   same line: it bends from one status into the next. Done, it closes into
   a ring and stands still.
3. **The thread is words.** No icons, no drawings. A sentence opens to its
   steps, a finished run folds into one sentence, a pinch does either for
   the whole thread. A question stands on the page.
4. **The header says what is going on**, and opens into what the run read,
   changed, checked, asked and shipped.
5. **The machine's side is history's twin**: its rows part at the machine's
   screen, and the glass clears there.

Not wanted: 3D, a check mark for success, a framed window on the machine's
side, a side that is mostly empty, anything that moves once work is over.
The sidebar, the thread's type and spacing, the bubbles, the composer and
the colours stay.

Every rule in [`ios/client.md`](client.md), section 8, stays, and
so does rule 7 of decision 0036. Approve takes no tap until its word has
stood for half a second and the whole question has been on the screen.

## Tried first, on an iPhone 18 Pro (iOS 27.3, optimised)

| | Frames | Median | p95 | Worst | Over 17 ms |
| --- | --- | --- | --- | --- | --- |
| The machine's rows parting, turned round halfway | 1,683 | 8.3 | 8.3 | 16.7 | 0 |
| A pinch over 60 runs (722 rows), six times | 1,202 | 8.3 | 8.3 | 21.2 | 1 |
| The same before each row was uncovered only as far as it is open | six pinches | 8.3 | 8.3 | 25.0 | 2 |

- **Rows**: one full-screen variable blur, whose mask is one pixel wide and
  is drawn again each frame.
- **Pinch**: the plain lazy list, with every row's height worked out from
  the pinch and the scroll put right by what the rows above gained. The row
  between the fingers stays within 4 pt and ends within 0.2 pt. Making the
  rows still takes the main thread up to 30 ms at a few moments, so part 2
  gets them ready before the pinch starts.
- Did not work: a layer with only the runs nearby (it stalled for
  100–170 ms as it came up), and SwiftUI holding a row by its id (it lost
  it by up to 350 pt).

## The parts

1. **The line**, wherever the app shows a status, the Lock Screen too.
2. **The thread and its questions.**
3. **The header** and its panel.
4. **The machine.**
5. **The start page, sheets, menus and changes.** Settings and sign-in came after.

A part is done when it looks and moves like the design, no frame is longer
than 17 ms on a phone, nothing runs while a thread is at rest, and its tests
pass. What a part replaces goes in the same commit.

## Part 1: the line

- **The rig** is a chain of 168 joints. A pose is the direction at each, the
  chain's length and its middle. Twelve drawings a second, twenty-four
  while it bends. `AppTests/DesignSystem/line.json` has the design's own
  points for every drawing, and the port is tested against them.
- **Core Animation plays it.** An act is worked out once, as paths every
  mark shares. The app does nothing per frame, and a mark that is over is
  one still path. This replaces the Metal renderer and its clock.
- **What stands still**: nothing going on, asleep, done, failed, stopped.
  The last three play once, and only if they were seen to happen. With
  Reduce Motion every status is one still drawing.
- **Which act**: from what a step is (`StepWords.kind`), so the line and the
  words cannot disagree. History knows only that a thread needs you, failed,
  starts, works or rests, and shows no more than that.
- **Sizes**: 33 × 22 in rows, 48 × 32 in the header and on sheets. Nothing
  smaller. Where there was a mark of 12 to 16 points the words say it.
- **The header** has the line to the left of the title, and names the kind
  of work under it. A new kind shows once it has lasted half a second and
  stays for two. A question, a failure and the end show at once.
- **The thread loses its status marks now**, because the old ones are gone.
  The symbols beside opened steps go in part 2.
- **Lock Screen**: iOS plays one change per update and nothing in between,
  so there the line goes from drawing to drawing.

## Part 2: the thread and its questions

- **Words only.** The symbols and points beside opened steps, the cross in a
  sentence, the arrow at a push, the ticks under a helper and the symbol by a
  question's note go. What failed is in red words. Opened steps stand 20
  points in, beside one plain line.
- **Three lengths.** *Summary*: what the user said, each run in one sentence,
  its last words and how it ended. *Story*: every stretch of work in a
  sentence, which is how a thread rests. *Steps*: every sentence open.
  A pinch takes the whole thread one length further. A tap on "Done" folds
  its own run, a tap on the run's sentence opens it, a tap on a sentence
  opens its steps, and a tap on a step opens the thing itself under it.
- **What a summary leaves out it does not hide.** Cards, helpers, notices and
  what failed beside the work stay at every length. A run whose beginning is
  not loaded has no summary, as it would look complete.
- **One place knows how far everything is open** (`Folding`). Row heights
  follow from it, so a pinch and a tap can be stopped and turned round. The
  row that was touched stays where it is: the scroll is put right, before
  each frame, by what the rows above it gain.
- **A question stands on the page**, without a box, and the rest goes soft.
  Deny and Approve take the composer's place. This replaces the card and the
  decision sheet.

What stays safe:

- Approve and Deny answer the one question on the screen, by its id. They are
  there only while it is, and only once all of it has been.
- Neither takes a tap until its word has stood for half a second: Approve
  stands where Stop was.
- "Reply instead" brings the composer back, and Stop with it. A draft stays.
- A push that Nanode holds back is never put as the agent's words.

Tested: which rows each length has, the run's sentence, how far things are
open through a pinch that turns round, when a question can be answered.
Watched: long and empty threads, a failure, offline, the smallest and largest
iPhone, large text, Reduce Motion, VoiceOver.

## Part 3: the header

- **One piece of glass** that grows from the header into a panel, over the
  thread, which goes soft under the sidebar's own blur. The line in it is
  the same line, four times as wide. Glass, words and line follow one
  value, so a tap half-way turns it round.
- **It says what the thread's last row says**, how long that has been going
  on, and at the end what it cost. With nothing under way it says whether
  the machine is on.
- **Read, Changed, Checked, Asked, Shipped** count the last run only, from
  its own steps. While its beginning is not loaded they say "at least", and
  the panel asks for the rest. A run of nothing but commands has no row for
  them. What it has none of cannot be tapped.
- **A tap on one keeps only that in focus**: the panel closes, the sentences
  that hold such steps open, the page goes to the first, and the header says
  "Showing what it changed". A tap on anything soft, a pinch or a length
  brings the rest back.
- **Summary, Story, Steps** are the lengths a pinch has.
- **What the header opened until now stays in reach**: with a question out of
  sight a tap still goes there; the task it waits for opens from the panel's
  words; power and cost are in the machine's menu.

What stays safe: while the panel is open, or anything but the question is in
focus, Deny and Approve are not there. They come back as they first came,
with their half second.

Tested: the counts, a run cut at its start, focus through a change of length,
answers under the panel. Watched as in part 2.

## Part 4: the machine

- **The other side of the thread.** One motion takes the reader to history on
  the left and to the machine on the right, with the same distances, fades and
  spring. A gesture goes one stop. The block, its page and its slide go.
- **Six rows on glass, the work behind them**: Screen, Files, Changes,
  Terminal, Tasks, Power and cost. One is always open: there the rows part and
  the glass is clear. The rows go with the finger, push the ones in their way,
  and pulled on, the open one takes the whole page. All of it follows a few
  numbers (`MachineRows`), so any of it can be turned round half-way.
- **It always opens at the screen.** Another row opens only when the reader
  opens it, and the next visit starts at the screen again. Code is never what
  is shown first. The row the agent is on has its value in blue.
- **What is behind a row comes from the log**, so it is there at once, with the
  machine asleep or away: the file read last, the edits of the run, what ran
  and what it printed, helpers and tasks, the cost. Only the screen, the folder
  and the whole diff are asked of the machine, and the diff only once the row
  is made larger. A row the run has nothing for keeps what the last run had.
- **The sheets for files, changes so far, power and the terminal go**: they are
  in their rows. A turn's own changes, a task's output and a helper stay sheets,
  because the thread opens them too.
- **A tap on the header's button goes to the machine, holding it opens the
  menu**, whose entries each open their row.
- **The screen** rests at the top of the page, near enough to read. A tap goes
  nearer, another back. The white button or turning the phone fills the phone
  with it. While it is off, the last picture stands there out of focus, kept in
  memory only.
- **The words** are `MachineStory`'s, with new ones for an agent that works
  without the screen, thinks, writes or waits for an answer.

What stays safe, each as it was: the warning before the first "Take control" of
a visit, in its own words, and only its button asks the backend; "Continue
here" always warns; in control is what the backend says; hands off when this
side, the thread or the app is left; while the user drives, a swipe does not
leave; the web view takes no touches; looking starts nothing, and the live view
is asked for once the side has settled; the terminal's sentences whenever it is
open, its questions before a long paste and a link; nothing of the machine in
the app switcher.

Tested: both sides of the motion, how the rows part, push and grow, that a
visit starts at the screen, what each says and holds, the story's new words, a pull in
the UI tests. Watched: beside the strips, in every state, with the keyboard,
turned, on the smallest and the largest phone, in large text, with Reduce
Motion and VoiceOver.

## Part 5: the start page, sheets, menus and changes

- **The start page's recent threads are history's rows**: a title, and the line
  beside it while the thread has something to say. The second line goes. While
  the user writes a task, everything but the composer is soft.
- **A sheet is words on the page behind it.** The page goes soft where it
  stands (.36 s), then the words come (after .2 s, in .26 s, rising by 26). They
  go the same way, sooner. No panel slides up. It is pulled down to leave, as a
  sheet is, and the page comes back into focus under the finger. One view does
  this for a step, a helper, a task's output and a turn's changes, and for what
  is chosen from.
- **Choosing** (where it works, the model, its effort) is a title and history's
  rows at the bottom of the page. The check goes from one row to the other. The
  menu with up to six repositories goes: one way to choose, however many.
- **A held message** stays where it is while the page goes soft, with Copy
  under it.
- **A turn's changes** show what is being read in focus, a file or a few small
  ones; those above and below wait, soft.
- **On the Lock Screen** the line stands before the title, and what goes on is
  under both.

Left as they are: the system's menus, alerts and confirmations; a file, picture
or recording, full screen. Left out: "Edit and resend",
"New thread from here" and the tests' count, as the app has nothing behind them.

What stays safe, each as it was: the question before a link is opened, control
characters shown and not obeyed, Approve and Stop on the Lock Screen with the
steps they have now ([0036](../decisions/0036-ios-live-activity.md)).

Tested: which file is in focus as a diff is scrolled; opening, pulling and
leaving in the UI tests. Watched: beside the strips, over long and short pages,
with the keyboard, on the smallest and the largest phone, in large text, with
Reduce Motion and VoiceOver.

## Settings and sign-in

The design has no picture of either, so its rules decide.

- **Settings are words on history, out of focus** (`glassSheet`): a group's name
  and its rows, without cards, circles or marks for what is well. A provider
  keeps its own mark.
- **One page gives way to the next**, words out and then in. A push would draw
  both through each other on glass. The way back is the arrow, or a finger from
  the screen's left edge, and the first page is where it was left.
- **What is typed for one thing** (a secret, a key, a token, a new password) is a
  glass sheet on the settings. While it is being sent, it can't be pulled away.
- **The default model** is chosen as every model is (`ChoicePage`).
- **Where the app refreshes by a pull today**, the pull is on a string. Let go,
  it rings, and it hums until the answer is there. These pages are left by the
  arrow or the cross, not by a pull.
- **Signing in**: what is not being filled in goes soft, as on the start page.

What stays safe, word for word: where a secret goes, said before the first is
saved; the email typed to delete the account, and the question after it; the
questions before signing out, unlinking, disconnecting and removing; a link code
only while a linking of this app goes on; values typed into the secure field,
sent once and cleared, and the field kept from the password manager.

Tested: the way in and back, a sheet held while it sends, the page after a
refused save. Watched: every page of the demo, before and after; on the
smallest and the largest phone, in large text and with Reduce Motion.
