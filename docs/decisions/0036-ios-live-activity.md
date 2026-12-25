# 0036 The Live Activity says what the thread says, and only the phone can read it

Date: 2026-12-16. Status: provisional (the agent that built it). The look is
the owner's: the second version of a Claude Design canvas, approved the
same day. **It changes a rule** (below, 2), which the owner has yet to
confirm.

The owner, on what it is for:

> this is something that would constantly be on for them until it's done so
> it needs to be extremely visually nice, be animated, easy to use

The first version drew the machine's screen in dots. "random dot bs", they
said, "i have no idea what half of this represent". So there is no picture:
plain words, and the blocks mark (since
[0037](0037-ios-one-line.md): the line).

## What was decided

1. **One activity for all threads.** One thread has the card to itself;
   several are a list of at most three rows. A thread that asks for
   something takes the card over, and the list comes back once it has its
   answer. iOS would stack an activity per thread and show one of them.
2. **The news is sealed for one phone.** Until now nothing a thread is
   about went into a push: "what a thread is about stays off the lock
   screen and out of Apple's hands". A Live Activity that kept to that
   would say "working" for an hour. Now:
   - *Out of Apple's hands* still holds. The phone makes a key for each
     activity, gives it to the control plane, and everything about a thread
     travels under AES-256-GCM. Apple sees that something came, when, how
     long it is, and an alert's fixed words. iOS opens nothing: the widget
     does. The key is one of the activity's attributes, which the app sets
     on the phone and no push carries, so it is gone with the activity.
   - *Off the Lock Screen* no longer holds for an activity. A title, a step,
     a question and its exact command are there to be read by whoever holds
     the phone, as a message's preview is. The user can turn Live
     Activities off for Nanode in iOS Settings. Ordinary pushes say as
     little as before.
3. **The control plane writes the news, whole, each time.** It reads where
   the user's threads are from the log, and sends all of it, not what
   changed. So a lost push or a restart costs nothing, and the card has one
   source whether or not the app runs. The app writes only the first card,
   before there is anything to tell.
4. **The words are the app's.** The news carries items of the log, and the
   widget says them with the thread screen's own code (`StepWords`,
   `StatusMark`). The server makes no sentence.
5. **What the user waits for goes at once; the rest can wait.** A turn's
   start and end, a question and its answer: priority 10, a second apart at
   least. What the agent is at: priority 5, which iOS does not count, five
   seconds apart. While an agent works the same news goes again every five
   seconds, only so that the mark moves (below); while a turn waits, every
   four minutes, so that a card with no news for ten can say "Last heard
   from".
6. **A phone is told once.** A device with an activity gets a turn's end and
   a question through it, with the same fixed alert, and no ordinary push
   beside it, unless the activity can't be reached.
7. **Approve wants the phone's owner and the whole question.** It is there
   only when all of what is asked is on the card, uncut; else the button is
   "Read it all", which opens the thread. On a locked phone iOS asks for
   Face ID. Deny and Stop only ever stop something, so they do not; Stop
   asks once more.

## Movement

iOS plays a Live Activity's changes, for two seconds at most, and nothing
moves between two updates. So the mark does not loop: it goes to its next
pose with each update. A step can take minutes, and on it the card looked
dead ("the animations LITERALLY don't work"), so the server sends a beat
though nothing is new. Nothing the app does can change that, nor the
frame rate, which is iOS's. What the app does decide is what changes into
what, and `LiveMotion` (`ios/Widget/LiveParts.swift`) has what iOS was
measured to do. In short: words leave before the next come; no line's place
or width depends on another's words; a clock is replaced and never faded;
with Reduce Motion everything is replaced at once.

## Considered and not done

- **The old rule, kept**: "Working", "Needs you", "Done". Private on the
  Lock Screen too, and not worth having there all day.
- **Words in the clear.** Simpler, and Apple would carry every command.
- **The key in the Keychain**, shared with the widget through the app group.
  It was built so, and works in the simulator. On a phone iOS's sandbox
  keeps a widget from the Keychain while it draws an activity (seen on iOS
  27.3; https://developer.apple.com/forums/thread/857673), and the card
  said only "Open Nanode to see your agents".
- **A notification service extension to open the news.** iOS does not run
  one for an activity's updates.
- **A frame of the video when it is done.** A widget may not use the
  network and a push has 4 KB. "Watch video" opens it.
- **Putting one up from the server** (push to start), for a turn that starts
  with the app closed. It needs a second token and a second kind of push;
  the next turn begun in the app has one anyway.
- **A mark that loops by itself**, as a font whose glyphs are its poses and
  a running timer set in it. Nothing Apple documents, one pose a second,
  and any iOS may end it.
- **A progress bar.** Nothing knows how far an agent is (0034).

## How it was checked

On the simulator (iPhone 17 Pro), every state and the changes between them
recorded and gone through frame by frame: the Lock Screen, the island small
and open, the Always-On form, larger text, Reduce Motion. With a local stack
and the real app: registering, the news sent, the end taken down once seen,
Reply, Stop, Approve and Deny on real threads. The server's tests cover what
is sent when; what it seals is opened by the Swift code in a test, and the
longest, nastiest texts stay under 4,096 bytes.

On an iPhone 18 Pro (iOS 27.3), with the debug build's sample threads: the
island small and open, and the Lock Screen's card while locked, opened
their news and changed as they do in the simulator. Stop asked, and then
said it was stopping: the widget may read the app group's defaults there
(`LiveHand`), though not the Keychain. `LiveActivityTests` does that, and
watches the mark move on a step that does not change.

## Left open

- Whether an update closes the open island under a finger. Opened by a UI
  test on iOS 27.3 it closed at the next update nearly every time, and a
  hold that met an update did not open it; one with nothing but a word in
  it did the same, so it is not our layout. Held by the owner it once
  stayed open through two. If it does close, a beat every five seconds
  makes Stop hard to reach.
- What a beat every five seconds costs the phone's battery, and how late iOS
  delivers them at priority 5. Each is also a few small queries for a user
  with an agent at work, more only for a thread that has moved.
- No push has reached a real phone: that needs this service deployed. With
  it are unseen: Face ID on Approve, 120 Hz, StandBy and its red night
  form, a Watch, a car.
- iOS ends an activity after eight hours. A longer turn goes on without one.
