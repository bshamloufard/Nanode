# The demo video: script

[nanode-demo.mp4](nanode-demo.mp4): 76 seconds, landscape, 3840 × 2160, 60
frames a second. One iPhone in the middle of the app's own grey (#161616).
The list on the left names the features and marks the one on the screen; one
sentence on the right says what it does. The only colour is the app's. Music
and quiet clicks, no voice, so it also works muted.
[nanode-demo-dark.webp](nanode-demo-dark.webp) and
[nanode-demo-light.webp](nanode-demo-light.webp) are the same cut, silent,
1728 × 1020, 30 frames a second. They have no background: the phone and the
words stand on the page itself, so they fit GitHub's dark and light themes, and
the README shows the one that matches. They play by themselves, because GitHub
does not play an mp4 that is stored in a repository.

One story, told in the order a person would live it: ask, watch, step in,
get the result, walk away.

| # | Time | On the phone | List | Sentence |
|---|---|---|---|---|
| 1 | 0:00 | The home screen | Nanode | A coding agent you run from your phone. |
| 2 | 0:03 | Type "Add a dark mode toggle to the home page and show me a video", send | Ask | Say what you want, in your own words. |
| 3 | 0:08 | The machine starts; the agent reads, edits and starts the dev server | Machine | The agent gets its own computer in the cloud. |
| 4 | 0:13 | Swipe to the machine: the agent's screen, live. Enlarge it, turn the phone sideways, and the agent tests the switch | Watch | See its screen live while it works. |
| 5 | 0:26 | Take control, move the pointer, click the switch twice, hand back | Take over | Your phone becomes the mouse and keyboard. |
| 6 | 0:36 | `npm test`, by hand | Terminal | Same machine, same files. Run anything yourself. |
| 7 | 0:40 | The recording and the screenshot arrive in the thread; the recording plays | Pictures and video | It shows you the result before you read any code. |
| 8 | 0:51 | The push, the pull request, the changes line by line | Pull request | Read every line it changed, right here. |
| 9 | 1:01 | CI fails while the machine is paused; it wakes, adds the test, pushes | Failed checks | The machine wakes up, fixes them and pushes. |
| 10 | 1:07 | The list of threads, three of them at work | Many tasks | Each one runs on a machine of its own. |
| 11 | 1:13 | The list stays | Nanode | github.com/bshamloufard/nanode |

## What is real in it

The app, the backend, the machine, its desktop and browser, the terminal,
the recording and the git push are the product's own code, filmed in the
iOS Simulator against the local stack
([getting-started.md](../getting-started.md)). GitHub is the stack's fake,
so the pull request and the CI failure are too, and the model's words and
steps are scripted. The machine runs on the same computer, not in the
cloud. Waiting is cut, some of it is sped up or slowed down, and the phone's
frame, the touches and the captions are drawn on afterwards.
