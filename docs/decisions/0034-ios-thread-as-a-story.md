# 0034 The iOS thread reads as a story: the agent's words are the page, its work folds into sentences

Date: 2026-12-16. Status: provisional (the agent that built it).

The owner, on the thread screen:

> I want it to be like a story, and you're following the agent as it
> works … easy to follow easy to expand to find specific things … people
> should enjoy watching their thread … this is what the user will stare
> at the most

This is what a thread looks like since, and why. How it is coloured is
[`ios-colour.md`](../ios-colour.md), how it moves
[`ios-motion.md`](../ios-motion.md), and what helpers and tasks say
[`ios-e-background-work.md`](../specs/ios-e-background-work.md).

## What was wrong

- Every call was a row of a "Steps" card. A page was mostly the names of
  tools, with what the agent said lost between the cards, and it grew
  with every call.
- What a stretch of work came to (the tests pass, eleven lines changed)
  was said nowhere.
- What was happening now was told in four places at once: the header, the
  last card's last row, a row under it, and a grey bar pulsing at the
  screen's edge.
- A compaction was not shown at all.
- The page moved with every new line, under the line being read.

## What was decided

1. **Work is told at three distances.** (A whole run now folds into a
   sentence too, a beat opens in its place on the page, and the sheet is a
   tap further: [0037](0037-ios-one-line.md).) Read past, a stretch of it is one
   sentence: what was done and what came of it ("Edited limiter.ts, ran
   the tests · 241 passed +38 −4"). A tap unfolds its beats, in order,
   down a thin line; looking around is one beat, however many files it
   took, and what ended badly always stands alone. A beat opens the thing
   itself in a half sheet (the diff, the output, the thought), and the
   sheet turns from one to the next like pages.
   *Why:* the outcome is what a reader wants, and the evidence is what
   they check. A count ("14 steps") or a time ("Worked for 1m 15s") is
   neither: it only says that something is hidden.

2. **The words are the app's own, and never a guess.** Both harnesses'
   tools are read into one set of actions (`StepAction`), and each is
   said as verb, object, outcome (`StepWords`). A command is read for
   what it is for ("Ran the tests"); one the app does not know is said in
   the agent's own note, or as it was typed. Outcomes come only from
   summaries the tools print. A check that says no was still made ("Ran
   the tests · 3 failed"); a change that did not happen was not
   ("Couldn't edit limiter.ts"). What the agent keeps for itself (its
   notes, the setup it records) is a beat, and no part of the sentence or
   of the lines counted.

3. **The past is told briefly, the present in full.** While the agent is
   at it, the last three beats stay unfolded and the ones before them
   fold into the sentence above. When the agent speaks or the turn ends,
   they fold too. So the page does not grow with the work.

4. **One live row, from a turn's first moment to its last.** (Its mark
   went, the header names the kind of work, and the pill is a round arrow
   to the end: [0037](0037-ios-one-line.md).) The status mark, what is being done, the turn's clock, and the last line the work
   itself said. It turns into how the turn ended. While the reader is
   somewhere back in the thread, its mark and words stand in a small pill
   over the composer, and a tap goes there. The header says only
   "Working", "Running 2 helpers" or "Needs your decision".
   *Why:* steps come and go several times a second, and what changes that
   often should be told in one place.

5. **Every voice has its side.** What the user asked stands on the right.
   What the agent says is the text of the page, on the left, with no box.
   What nobody said stands in the middle: the hour, a push, the machine's
   life, a compaction. A compaction is a line right across the page with
   what it came to ("The agent summarized 171K tokens into 18K and
   carried on"): what is above it is all still there for the reader, and
   no longer for the agent.

6. **A card is something made, or asked.** (A decision that waits is no
   card any more. It stands on the page, and the rest goes soft:
   [0037](0037-ios-one-line.md).) An artifact, the files a turn
   changed, a thread it started, a decision that waits. A picture is
   shown as itself; things that only have a name share one card when they
   come together. Once it is made, a decision is a line. Everything else
   is type on the page. The decision that waits is the one loud thing.

7. **A thing is told once.** A call whose outcome has a row of its own
   (the approval it asked for, the branch it pushed, the pull request it
   opened, the thread it started) has no beat. Each turn that changed
   files keeps its card, and the card keeps its diff: a tap on a file
   opens it there at once, also when the machine has paused since. The
   changes read file by file.

8. **The page is turned, not scrolled.** It opens at its end. It stands
   still while there is room under the end, then goes on by what does not
   fit and a third of a page more, and stands still again. It never goes
   back by itself. A finger on it stops the following; what the reader
   opens stays under that finger, and is not news; older rows land above
   without moving what is read (`FollowingScroll`).

9. **Things land and leave in order.** What gives way is gone before what
   replaces it shows: words, marks, rows and whole pages. A row is
   uncovered only as far as the ones below have made room for it. What
   unfolds opens like a blind. Two things are never drawn over each
   other.

10. **One glass, clear.** The header's title now stands on glass, as its
    buttons do: a white screenshot passing under the header made the bare
    title unreadable. The first build smoked all glass with a card's
    grey; the owner saw it on their phone and asked for the clear glass
    back ("I really like the material glass color of what we had before").
    Only the pill that floats over the thread's pictures is still smoked.
    The solid fade
    that once hid such a picture went at the owner's request and stays
    gone; the system's hard edge is a slab across the page; a material
    with a masked edge would be a second gradient.

11. **The bar at the screen's edge is gone.** It said that the machine's
    screen is one swipe away, by pulsing for as long as the machine was
    on, also after "Done", and it stood in the column the results stand
    in. The button in the header and the swipe are as they were.

12. **Being connected goes without saying.** The new thread screen had a
    pill with a pulsing green dot, "Connected", at its top right. The
    owner: "it feels so sloppy so AI". It is gone. A lost connection is
    told in words in the middle of the header, where a thread says it,
    and "Connecting…" only once it has lasted two seconds.

13. **A sheet's way out is always at its right edge,** on every page of
    it. What can be done with the page is at the left, or beside the way
    out where the way back has that place.

## What it changes

- Decision [0022](0022-ios-app-architecture.md): a tool call is no longer
  a row of a Steps card.
- Decision [0023](0023-ios-colour-language.md): a thread's title stands
  on glass too. Glass takes no hue and no ring.
- Decision [0027](0027-ios-status-mark.md): the words beside the mark in
  the header no longer name the step.

## Where it comes from

Read in December 2026.

- [The chat tells what the assistant is doing](https://conchagent.com/decisions/0103-the-chat-tells-what-the-assistant-is-doing/).
  Fold steps into their outcome and let one live line coalesce. Hence 1
  and 4.
- [Activity, as Block's Buzz sees it](https://github.com/block/buzz/blob/main/VISION_ACTIVITY.md).
  Verb, object, outcome; failures rise and reads recede. Hence 2.
- [Showing the work of agents](https://www.lukew.com/ff/2142/showing-the-work-of-agents-in-ui)
  and [designing Grok's bot](https://x.ai/news/designing-grok-bot). One
  line that opens; people who could see one step wanted to see the rest.
  Hence 1 and 3.
- [Cursor's forum on hidden tool calls](https://forum.cursor.com/t/new-version-hides-agent-tool-call-details-in-defiance-of-setting/165292)
  and [on compactions in Claude Code](https://github.com/anthropics/claude-code/issues/106092).
  What people say when a folded line hides the story, or a compaction
  goes by unmarked. Hence 1 and 5.
- [Apple on materials](https://developer.apple.com/design/human-interface-guidelines/materials).
  Glass is for navigation and not for content. Hence 6 and 10.
- [Family values](https://benji.org/family-values) and
  [a chat that does not jump](https://flintc.github.io/chat-scroll/recipes/agent-status).
  Every change comes from where the last one was. Hence 8 and 9.
- Claude's iOS app, frame by frame from a recording the owner gave: one
  line in one slot whose words give way to each other, a run that ends as
  one sentence, and a sheet for the rest. Codex, Cursor, v0, Perplexity
  and GitHub on a phone, through Mobbin.

## Considered and not done

- **Only the live line while the agent works,** as Claude's app has it.
  What was done a moment ago is gone before it can be read. Three beats
  are enough to follow and not enough to fill the page.
- **A bar or a count of how far it has come.** The agent has no plan it
  could be measured against.
- **Glass for the cards.** It is not what glass is for, and text on it is
  harder to read.
- **Following every line.** That is right for output, which is watched go
  by, and the task log still does it. It is wrong for what is read.

## How it was checked

On the simulator (iPhone 17 Pro, iOS 26.5), with the demo's threads: a
whole run with its approval (`-demoScene run`), and the others opened,
scrolled, unfolded and left again; recorded, and gone through frame by
frame. With the smallest and the largest text the app allows, and with
Reduce Motion.

The mapping, the words, the stories and the layout are pure and have
tests in `NanodeAppTests`. The thread list's gestures still pass theirs
(`SidebarGestureTests`).

## Left open

- It is on a phone since the day it was built, but no real run has been
  watched there yet. The rules of 2 are read from what both harnesses are
  known to send, and from what agents are told to do (the `nanode`
  skill); a real week of threads will show commands it has no words for.
- The demo's longest thread is a few dozen rows. A real one can have
  hundreds, loaded a page of events at a time.
