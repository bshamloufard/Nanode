# 0037 The app says it in blur, one line and words

Date: 2026-12-22. Status: the look is the owner's; how it is built is
provisional (the agent that built it). Built in five parts
([spec](../specs/ios-one-line.md)); this grows with them.

The owner's five points: blur means "not now"; one line and two dots say
what the agent is doing; the thread is words; the header is the one place
that says what is going on; the machine's side is history's twin.

Replaces [0027](0027-ios-status-mark.md) and
[0030](0030-ios-working-loops.md), and
[0035](0035-ios-machine-is-a-block.md) but for its safety list, and changes
parts of
[0034](0034-ios-thread-as-a-story.md) (1, 4 and 6) and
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

## 2. The thread and its questions

- **Nothing is drawn beside words.** The symbols of steps, the cross at a
  failure, the ticks under a helper and the small signs under a message are
  gone. A failure is in red words, a warning in amber ones. Cards keep
  their pictures.
- **A run can be one sentence.** It leaves out what stands on the page
  anyway: cards, helpers, notices. A run whose beginning is not loaded is
  not summed up, as the sentence would claim to be all of it.
- **One value says how far everything is open** (`Folding`), and rows only
  follow it. So a pinch can be turned round, and a tap can come in the
  middle of it.
- **The page is held while rows change their height** (`ScrollHold`): in
  each frame it is moved by what the rows above the held one are about to
  gain. *Tried first, twice:* a run's sentence and its steps as rows of
  their own. Without a height they made SwiftUI hang once VoiceOver read
  the page; taken out and put back they moved the page for a frame, by up
  to 600 points. Now no row comes or goes: a sentence and its steps are one
  row, and a run's sentence is a part of the first row it stands for.
- **A question stands on the page and is answered there.** The card and the
  sheet are gone. The safety rules are section 8, rule 9 of the
  [handoff](../ios-handoff.md); the two that are new are that the answers
  wait until all of the question has been on the screen, and that they take
  no tap for half a second, as Approve grows out of Stop. On the way back
  the composer takes none either, so a second tap on Approve cannot stop
  what it let go on.
- **An unanswered question does not spring up** when its thread is opened.
  It is where it was asked, and the header leads to it.
- **While the reader is further up,** a round arrow leads to the end. What
  is going on is in the header.

What was left out, as the app has nothing behind it: editing and resending
a message, and starting a thread from the middle of one.

VoiceOver is given the question, its facts, "Reply instead" and then the
answers, and not the composer's field under them. This was read from the
app's own lists, for a question that waits and for one that arrives in a run;
nobody has listened to it yet. No test keeps it: a UI test is told another
order, and a unit test, which has no app around it, is told nothing.

## 3. The header

- **It grows instead of opening something.** One value (`GrowingGlass.open`)
  has the glass, its words, the line in it and the two buttons beside it,
  so a tap half-way turns all of it round. The thread behind goes soft with
  the sidebar's own blur. The composer stays sharp: Stop is there.
- **It counts the last run, from its steps** (`RunTally`), read as the
  thread reads them. It never says more than is known: "at least 3 files"
  while the run's beginning is not loaded, no time and no cost while there
  is no connection, and nothing at all for what the run has none of.
- **One sort of work in focus** is the thread at its middle length with a
  few sentences kept open (`Folding.go(to:keeping:)`), so a pinch or
  another length takes it from there like any other.
- **Answers are never under it.** With the panel open, or anything but the
  question in focus, Deny and Approve are gone and Stop is there. They come
  back as they came at first, with their half second.
- **What is happening now stands under the lazy stack, not in it.** The
  focus moves the page by itself, and in the stack that row could end up
  just past what SwiftUI keeps laid out: it was measured, dropped, guessed
  at and measured again, for good, as soon as VoiceOver or a test read the
  page. *Tried first:* going there in small steps, which only made it
  rarer.

What moved: the header used to open the machine's power sheet, which is in
the machine's menu, and the task it waits for, which now opens from the
panel's words. With a question out of sight a tap still goes there.

## 4. The machine

- **It is the thread's other side.** One motion (`SidebarTransition`) takes
  the reader to history on the left and to the machine on the right, so
  both have one distance, one fade and one spring. The block, its page, its
  menu's sheets and their code are gone.
- **Every place follows from a few damped numbers** (`MachineRows`): which
  row is open and how far, how much of the page it has, whether the screen
  is turned or in the user's hands. A row pulled, dropped, tapped or turned
  round on its way is the same sum with other numbers.
- **The glass is one live blur with a mask** (`MachineGlass`), as in the
  sidebar, over pages that never move with the rows. So nothing is drawn
  again while rows part.
- **It always opens at the screen**, and only the user opens another row.
  *Built first, as designed:* the rows followed the agent and rested on
  Changes. So the first thing seen was nearly always code, in an app that is
  there to show less of it. The row the agent is on still says so in blue.
- **What is behind the rows comes and goes with the words**, by the same way
  and fade. The design had it only fade where it stood.
- **What the log knows needs no machine**: the file read last, the edits,
  what ran and what it printed, helpers, tasks, the cost. They are there
  with the machine asleep or away. Only its screen, its folder, its
  terminal and the whole diff are asked of it, and looking starts nothing.
- **The safety list of 0035 stands**, word for word, and one rule is new:
  the warning's own "Take control" takes no tap for half a second, as it
  can come up right under the button that asked for it.
- **What softens above a line that is being written shrinks with the gap.**
  The design's lengths took half of it on the smallest phone.

What was left out: the glow of a bright page on the glass round it (the
blur shows its light already); the agent's own pointer, whose place the app
is not told; how far a check has counted. New lines come in by a fade, not
out of a blur. The terminal's own page goes back by "Done", because its
keys have the bar's place.

## 5. The start page, sheets, menus and changes

- **A sheet is words on the page behind it** (`glassSheet`). The page goes
  soft where it stands, then the words come. Pulled down, the page comes
  back into focus under the finger. It is a full-screen cover shown without
  the system's animation, so focus, VoiceOver and the way back are iOS's.
- **The blur is half the design's number.** Core Animation's filter is about
  twice as soft as a browser's `blur()` with the same radius: 8 here is what
  the design draws as 14.
- **What is behind is never brighter than a fifth.** A white screenshot
  under the words made code unreadable. A layer that only darkens caps it
  and leaves dark parts as they are; a deeper grey would have made every
  sheet duller for the sake of a few.
- **A diff has its focus on what is being read**: the file at the reading
  line, with small ones after it up to half a page (`FileFocus`). *Tried
  first:* one file at a time, as drawn. Real changes are often a line in
  each of many files, and all but two lines of the page were soft. The
  reading line goes from the top of the page to its end as the diff is
  scrolled, so no file is left out. A diff that fits the page is all in
  focus.
- **One way to choose**, for the repository, the model and its effort
  (`ChoicePage`): rows low on the page, and the room above them is the way
  out. A list long enough to be searched starts at the top, as the field
  otherwise moved under the typing. "More models" is there only if there
  are more.
- **A held message is copied whole.** Selecting a part of one's own message
  went, as holding it now does this.
- **The Lock Screen's words stand under the line and the title** and have
  the card's whole width. Its buttons and their steps are
  [0036](0036-ios-live-activity.md)'s, unchanged.

What was left out: "Edit and resend" and "New thread from here" under a held
message; how many tests have passed.

### 6. Settings and signing in

The design has no picture of them, so they follow its rules.

- **Settings are words on history, out of focus.** Cards, dividers, the circle
  with an initial and the green check of a linked GitHub are gone, and every
  warning is said as it was. A provider's mark stays: it is the maker's.
- **Pages change places instead of being pushed**, as a push draws both through
  each other on glass. So the way back is ours: the arrow, or a finger from
  the left edge as it lifts. The page does not follow the finger.
- **What is typed is a sheet on the sheet**, held while it is being sent. Each
  sheet's way out knows its own sheet: before, a key that was taken closed all
  of settings.
- **The string that is pulled to refresh** is here, the only place where a pull
  refreshes. The system asks for the news with the finger still down, so the
  string waits for it to lift before it rings. These pages are not left by a
  pull.
- **Signing in** keeps its layout. Who signs in and where are never in focus
  together.

## How it was checked

The line:

- `LineTests`: every drawing of all 17 statuses within 0.15 of a point (in a
  box 120 wide) of the design's, and three bends between statuses.
- Watched frame by frame in recordings, in the header and on the Lock Screen,
  through a run; on the smallest and largest iPhone, with the largest text,
  with Reduce Motion, offline and after a failure.
- On an iPhone 18 Pro (iOS 27.3, optimised), the thread list swiped open and
  shut (`SidebarSwipePerfTests`): no hitches before or after, and the app's
  processor time for it went from 3.35 s to 2.24 s.

The thread:

- `FoldingTests`, `TimelineLayoutTests` and `WorkStoryTests` for the state
  behind every gesture; `ThreadFoldingTests` pinches, folds and answers in
  the running app, on the smallest and the largest current iPhone, and with
  Reduce Motion.
- Watched beside the design frame by frame: a run folding and unfolding, a
  question coming and going.
- On an iPhone 18 Pro (iOS 27.3, optimised), a made-up thread of 60 runs
  pinched by a script: 10 of 5,054 frames took longer than 17 ms, the
  longest 25 ms, nearly all in the first three frames of a pinch, when the
  rows it will show are made. The row between the fingers stayed within
  0.3 of a point. Small changes came after; it was not measured again.

The header:

- `RunTallyTests` for what it counts, `FoldingTests` for the focus and for a
  length turned round on its way; `ThreadFoldingTests` opens it, keeps one
  sort of work in focus, and finds nothing to approve with under it.
- Watched beside the design frame by frame, opening, closing and turned
  round half-way; with a failure, a question, a sleeping machine and no
  connection, on the smallest and largest iPhone, with the largest text and
  with Reduce Motion.
- Counting a run of 400 steps takes 27 ms once and 0.2 ms after that.
- On an iPhone 18 Pro (iOS 27.3, optimised), moved by a script while its
  screen ran at 60 Hz: 32 moves without a late frame on the way.
- The same at 120 Hz, opening, closing, turning round, every sort of work
  and every length: 13 of 3,301 frames took longer than 17 ms, the longest
  40 ms. Six of them were the first frames after a tap.

The machine:

- `MachineRowsTests` for how rows part, push, grow and turn round,
  `MachineWorkTests` for what a run has for each row, `MachineStoryTests`
  for the words; `SidebarGestureTests` pulls a row open and on to the whole
  page, and finds that control is taken only by the warning's own button and
  that no swipe leaves while the user drives.
- Watched beside the design: both ways in, parting, the whole page, waking,
  the screen near, turned, driven and typed to; and, in every state, asleep,
  offline, paused, waiting for an answer and held elsewhere. On the smallest
  and the largest iPhone, with the largest text and with Reduce Motion.
- The demo's sample screen stood in for a real one. It was not run against a
  real machine.
- On an iPhone 18 Pro (iOS 27.3, optimised, 120 Hz), moved by a script while
  the demo's run went on: in and out, every row, a pull turned round, the
  whole page. 28 of 2,438 frames took longer than 17 ms, the longest 35 ms.

Sheets, choosing and changes:

- `FileFocusTests` for which files are in focus; `GlassSheetTests` chooses,
  pulls a sheet too short and then far enough, pages on, scrolls a diff back
  before it leaves, and copies, on the smallest and the largest current
  iPhone, and with the largest text and Reduce Motion on the smallest.
- Watched frame by frame: a sheet opening, leaving and turned round
  half-way; a message held; 61 changed files; 45 repositories and a search
  that finds none; the Lock Screen through a run and with the longest words.
- On an iPhone 18 Pro (iOS 27.3, optimised, 120 Hz): 13 of 2,208 frames took
  longer than 17 ms while sheets came and went and a diff of 61 files was
  scrolled. Opening a step takes one frame of 50 to 90 ms before anything
  moves. An empty page there took 35 ms, which is iOS putting one up.

Settings and signing in:

- `SettingsTests`: a page and back by the arrow and by the edge, a pull that
  leaves and one that asks for news, a key held while it is sent, refused and
  then taken, signing out and in; on the smallest and the largest current
  iPhone.
- Every page watched, four of them also on the smallest phone and four in very
  large text; the string frame by frame, and with Reduce Motion, where it does
  not swing. The demo has no failed load of usage or secrets, so those were
  not seen.
- On an iPhone 18 Pro (iOS 27.3, optimised, 120 Hz), in, out and every page
  twice, by a script: 25 of 2,127 frames took longer than 17 ms. The longest
  was 85 ms, the first time settings opened; after that 25 ms. The string was
  not measured, as a script cannot pull it.

At rest a thread wakes the app one to five times a second and takes about 1%
of a core (simulator). It was not measured cleanly on a phone.
