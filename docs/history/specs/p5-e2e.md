# Spec: the video test and the take-control test

Phase 5, second wave: starts when the desktop, the tools and the control
plane's side have been joined. One implementer. `crates/nanode-e2e`,
`crates/nanode-cli`, `crates/nanode-fakes` (the fake model's script, if a
directive is missing). Read `p5-overview.md` ("The exit tests").

## What

1. `the_agent_sends_a_video` and `the_user_takes_control` as the overview
   defines them, on the local provider with the real display, Chromium,
   ffmpeg and VNC programs, skipped with a clear message when one is
   missing.
2. `nothing_runs_without_a_screen_task`: a thread that never uses a screen
   tool starts no display, browser or recorder; one that did has none left
   after it pauses.
3. `nanode artifacts <thread>` lists artifacts and `nanode artifact
   <thread> <id> [-o file]` downloads one; `nanode live-view <thread>`
   prints the URL; `nanode control <thread> user|agent`.

## How we will know it works

Each test passes three times in a row with `--test-threads=1` and with the
default thread count, leaves no process and no temporary directory, and
says what was real and what was fake in its output. Every earlier
end-to-end test still passes.

## Must not

- Loosen a test, add a sleep, or raise a timeout to get a pass.
