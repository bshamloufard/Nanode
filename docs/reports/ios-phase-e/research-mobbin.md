# Mobbin research: background tasks, subagents, child threads, waiting state (iOS)

Source: Mobbin MCP, iOS screens and flows, ~30 queries. All links are `https://mobbin.com/screens/<id>` (or `/flows/<id>`).
Judged against: calm grey-material UI (Linear / Notion / Cursor), colour only as a small status mark, monospace for machine output, motion that carries meaning and respects Reduce Motion.

Queries run (generic): deployment build logs; AI coding agent task in progress; Cursor background agents list; GitHub Actions workflow run; Cursor agent conversation with tool calls; Manus parallel subtasks; Slack thread replies; Linear sub-issues / parent link; branched conversation; Discord thread from message; downloads in progress with pause/cancel; live activity lock screen; multiple timers; hosting deployment detail; GitHub Copilot agent session; ChatGPT task list; Claude chat; Replit-style agent; terminal SSH session; live log viewer with filter; Cursor flow; cancelling a running workflow (flows); sub-agents delegation; Muse task detail; voice recording in progress; Telegram comments; Notion breadcrumb; upload queue; TestFlight build (no results); AI agent failed + retry; long-running job "you can leave"; ongoing call banner; reply thread view.

---

## 1. Background tasks (running processes: see, watch output, stop)

### 1.1 GitHub — Actions job in progress
- In progress: https://mobbin.com/screens/a3086985-2b47-4048-af7e-81f6941cfab2
- Failed: https://mobbin.com/screens/cf2cc5a8-b2e8-4037-acaa-5fd3e08c5b6f
- Run summary: https://mobbin.com/screens/60e0c4ac-c17f-46bf-afdf-d1c141b29e4b
- What works: one row per step, step name in **monospace** (it is a command), duration under it ("13s", "0s"). Status is a single small glyph at the leading edge: filled check (done), ringed dot (running), hollow ring (pending), slashed circle (skipped), red x (failed). Header subtitle carries run state as text: "In Progress · just now" / "Failed after 20s". Running row says "Running..." instead of a duration; pending rows say "Pending". The list does not animate; state is read from glyph + word.
- Stop: floating capsule bottom-right, "× Cancel workflow". After failure it becomes "Re-run ⌄" in the same slot: the action slot is stable, its verb follows the state.
- What fails: the cancel capsule is a filled red destructive control (a tinted control, against our rules), and floats over content. Pending rings are tinted amber. Status glyphs in green/red/amber are fine as marks, but there are too many coloured marks on screen at once.
- Transfer: the stable action slot whose verb changes with state (Stop -> Restart/Re-run), header subtitle "Running · 2m 14s" / "Exited 1 after 20s".

### 1.2 GitHub — step log
- https://mobbin.com/screens/1c7ad538-8b31-4466-9bd7-691be6bc407c
- What works: full-screen, line-numbered monospace log. Title = the step command ("Run npm run lint"), subtitle = breadcrumb "CI / build-and-test (pull_request)". Final line "Error: Process completed with exit code 2." gets a red line number and pale red line wash. The log is the whole screen; no chrome except nav.
- What fails: static, no follow-tail, no "jump to latest", no search visible. Lines are truncated horizontally (no wrap) which is right for logs but there is no horizontal affordance. The red line wash is a wash; use a gutter mark instead.
- Transfer: line-number gutter as the place where status marks go (error line = small red mark in the gutter), breadcrumb subtitle naming the thread and task.

### 1.3 v0 — Console sheet
- https://mobbin.com/screens/6f8c4407-8d0f-4d5c-9cb0-f46e4f89a152
- With filter menu: https://mobbin.com/screens/d2744109-e571-4ff9-924e-16ca4bb9d0ac
- What works: sheet titled "Console" with count "20 logs". Each entry: tiny "SERVER" source tag, clock glyph + timestamp in mono, then monospace body. Filter menu with checkmarks: Logs / Info / Warnings / Errors / Debug. Bottom bar: "Clear logs" (secondary) and "Copy all" (primary). Fade-out at the bottom edge hints more content.
- What fails: per-line card chrome (tag + timestamp row + separator) triples the height of each line; with megabytes of output it is unusable. No tail-follow, no stop for the process producing the logs. "Copy all" on MBs of text is a trap.
- Transfer: level filter as a menu not chips; "Copy" scoped to visible/selected range; a count in the title. Drop per-line chrome: one line of mono per log line, timestamps optional in a gutter.

### 1.4 Perplexity — inline Terminal blocks inside the step list
- https://mobbin.com/screens/b102c0f7-33cc-462b-a53a-4999064b8a67
- What works: within the agent's step list, a step "Generating the AI Remote Work Trends 2026 PDF r... ⌄" expands to grey boxes labelled "● Terminal" with the command, then a second box showing the last ~5 lines of output in mono. Calm grey fill, tiny dot as the only mark. This is a tail preview embedded in the timeline, not a full log.
- What fails: no way to tell if the process is still running vs finished from the block itself; no stop; no open-full-log affordance visible.
- Transfer: **inline tail** (3–5 mono lines, grey well) at the point in the timeline where the agent started the task, with a status mark in the label row. Tap opens full log.

### 1.5 Fabric — recording capsule and upload tray
- Recording capsule: https://mobbin.com/screens/325b348f-5710-41f7-a879-dd9e18c494b3
- Upload tray: https://mobbin.com/screens/5147837c-94f4-4b9b-889f-4af0e985dcd6
- What works (capsule): a dark capsule docked above the bottom sheet: utility icons, a tiny live waveform, a small red dot, "00:00:30" timer, and a white "Stop" button at the trailing end. The live transcript scrolls above it. Everything about the running thing is in one object; stop is on that object.
- What works (tray): "3 uploading" header with a thin overall progress bar, a collapse chevron and a dismiss; each row: clock glyph (queued), filename, "In queue...", and a per-row "Cancel" text button. Collapsible means it can shrink to one line.
- What fails: the tray floats over unrelated content and covers it. The capsule is black, heavy.
- Transfer: thread-level docked capsule above the composer: "● 2 running · dev server, tests" collapsed; expands into a tray with per-task row (name, mono command, elapsed, Stop). Per-row stop as a text button, not a red pill.

### 1.6 Evernote — global recording bar + inline anchor
- https://mobbin.com/screens/3ea49725-0f9a-4005-81bd-523ad8e47f21
- What works: two presences of the same running thing. (a) A bar across the top with a stop glyph, waveform and "00:07" timer. (b) An inline placeholder at the cursor position in the note: "Audio recording in progress" with an empty ring. The inline anchor tells you *where* it belongs; the bar tells you *that* it is running wherever you scroll.
- What fails: the top bar is a full red wash. The inline placeholder has no stop.
- Transfer: the anchor-plus-docked pattern for tasks; colour only in a dot.

### 1.7 GoPro Quik — saving media queue
- https://mobbin.com/screens/d9d1710a-5585-42da-ae77-c4811a8ed7b0
- What works: header "Saving Media 2/4". Rows: "Complete · 459 KB", "00:27 remaining", "Waiting", "Waiting". The running row has a hairline progress bar along its bottom edge only; per-row × on non-complete rows. Status as words, not icons.
- What fails: info banner "Stay on this screen..." (we must never need this). Blue bar.
- Transfer: words for state ("running 1:42", "exited 0", "stopped"), hairline progress only on the active row, per-row stop.

### 1.8 TextNow — "In Call · Tap to return"
- https://mobbin.com/screens/cb41affd-6b29-4d55-a3da-c2e33e31617a
- What works: a compact dark bar under the nav: phone glyph, "In Call • Tap to return", timer "00:00" trailing. Shows a running thing from a different context and gives the way back in one tap.
- Transfer: from a child thread (or anywhere else), a slim bar "Tests running in Parent thread · 1:42 ›".

### 1.9 Cursor — Live Activity / Dynamic Island
- Single agent: https://mobbin.com/screens/98941b1a-6b56-4c6e-ba51-81aad253e562
- Multiple: https://mobbin.com/screens/8069ba2d-155b-4529-af17-e639c1495751
- What works: monochrome. "Working" label top-left, elapsed "0:10" top-right, title large, footer "calendar-todo main" (repo + branch) under a hairline. Multi: "1 Active" with rows "Calendar backend security — Done", "Calendar view function... — 4:44". No colour at all; state is a word or a timer in the trailing column.
- Transfer: the trailing column carries either a running timer or a terminal word ("Done", "Exited 1"). This is the cleanest "list of running things" seen.

### 1.10 Any Distance — Live Activity
- https://mobbin.com/screens/4ba75bbe-ea5f-4a7a-8555-97e5e25ee091
- What works: grey material card, mono numerals, a single small green dot + "Tracking" top-right. Proof that a running state can be signalled with one dot and a word.

### Background tasks — baseline / clichés seen
- Per-row spinners on every item (YouTube Music "Waiting... 0%" rows https://mobbin.com/screens/1ee97c45-5d34-49e7-9940-43abc5563a92; Linktree upload spinners https://mobbin.com/screens/4849a470-61a8-40e2-9bee-2673705f3cc8).
- Percentages on indeterminate work (CapCut "Generating video · 0%" https://mobbin.com/screens/e8396748-553a-486d-af73-bf502b13b037).
- Red filled destructive pills for cancel (GitHub, PlayStation "Cancel", Singapore Airlines "CANCEL (100%)").
- Console views that are lists of cards (v0).

---

## 2. Waiting state ("waiting", not "thinking" or "stuck")

### 2.1 Manus — thinking vs waiting vs step timer
- Wide Research running, "Thinking": https://mobbin.com/screens/8a153d98-64f5-4d63-a0c4-e079dd7511d5
- Waiting for confirmation: https://mobbin.com/screens/5d0f4b76-a8c3-44d5-9ef1-026be6656cbe
- Waiting gate before start: https://mobbin.com/screens/349a056c-9781-458c-a31e-22863eb4df7f
- "Taking too long? ... Skip": https://mobbin.com/screens/59294d00-2e82-406d-a422-a8efa4cd10ab
- What works: a persistent pill above the composer always names the current step with an elapsed timer: "Generate 50 posters using parallel proc... 02:25". When blocked on the user it changes to "Manus is waiting for your reply 02:08" and an inline line "Manus will continue after your confirmation". Thinking is a separate small line ("● Thinking") in the timeline. Three different nouns, three different places. The send/stop button also changes (stop square while working, disabled send while waiting).
- The "Taking too long? You can move on by skipping incomplete ones. [Skip]" card appears only after time passes: a wait affordance that turns a stall into a decision.
- What fails: yellow tinted status text and yellow dashed rings; the bottom pill is decorative (thumbnail placeholder).
- Transfer: a dedicated "current state" line with an elapsed timer whose noun changes: Thinking / Running `npm test` / Waiting on `npm test` / Waiting for you. Late-appearing "still waiting" affordance (offer: view log / stop task) instead of a spinner that spins forever.

### 2.2 GitHub Copilot — Queued vs Working with elapsed
- Queued: https://mobbin.com/screens/153f6ad3-2b60-4ec8-a4db-95bda54c5b23
- Working: https://mobbin.com/screens/13e22b46-b056-463d-b90f-5dc0b39e1613
- Later: https://mobbin.com/screens/a121c71f-f680-42ea-b08f-c491427e01a3
- What works: a session card whose header row shows the task title, a ringed status mark, and elapsed time ("28s", "1m 4s") with a disclosure chevron. The last row of the card is a status line: grey dot "Queued..." or blue dot "Working...". Queued and working are explicitly different words with different dot colours.
- What fails: "Working..." is all it says; no indication what it's working on or whether it is blocked.
- Transfer: the dot + word status line at the end of the live turn; elapsed in the header.

### 2.3 ChatGPT Codex — "Working for 21s", approval as a state
- Working: https://mobbin.com/screens/fee76439-e4ce-4ff1-88fb-5f50a6bdf114
- Approval card: https://mobbin.com/screens/66d3d324-3da8-466d-bf6a-892e14ed79d6
- What works: plain grey "Working for 21s" heading the turn (time as the evidence of life, not a shimmer). Collapsed tool groups: "Listed files and ran 2 commands ⌄". When blocked on approval the composer is *replaced* by a card: question, mono command, "Approve" / "Always approve", and "Tell Codex what to do ... Deny". The blocked state takes over the input area so it can't be missed.
- What fails: usage-limit message is an orange wash (https://mobbin.com/screens/ccd105fe-7aa5-4b9f-b4cc-0e9025c1c9ac).
- Transfer: "Working for 1m 12s" -> "Waiting on tests for 48s" as the same slot; blocked-on-user states own the composer.

### 2.4 ChatGPT Deep Research — card with stop inside, stopped state collapses
- Running: https://mobbin.com/screens/331e907c-fbaf-4b99-9140-6872d64839a9
- Stopped: https://mobbin.com/screens/d046e8d0-2f88-4f1a-a222-b8fd57d5917e
- Flow "Canceling a deep research": https://mobbin.com/flows/0a832631-51ac-4373-9550-1b023828618f
- What works: a bordered card with a plan checklist (filled check = done, ring = running, partial ring, dashed ring = not started), a one-line status ("Citing global and regional fertility trends..."), a thin progress bar and a small square stop button inside the card on the same row. After stop the card collapses to one line "Research stopped" with an expand glyph; expanded, done steps keep their check and the rest are greyed. The record of stopped work remains, compact.
- Transfer: stop lives in the object; stopped objects collapse to a one-line record that can be re-expanded. Dashed ring for "not started" is a good grey-only glyph.

### 2.5 TikTok Tako / Gemini — "you can leave"
- TikTok: https://mobbin.com/screens/a8071f22-df16-4c2f-88e3-4f372b430105
- Gemini: https://mobbin.com/screens/8fd62687-58f7-49fd-bfa9-3c1119cb3a53
- What works: explicit copy: "This might take a few minutes, so feel free to keep chatting or leave... I'll message you when it's ready." Gemini: "As soon as your report is ready, I'll let you know... feel free to leave this chat." + a card "Starting research...".
- What fails: TikTok gradient progress bar and "5 mins left" guess.
- Transfer: for long waits, say what you are waiting on and that leaving is fine; promise a notification. Never invent an ETA for a process whose length is unknown.

### 2.6 Mindtrip — "Thinking longer · Skip", hand-off language
- https://mobbin.com/screens/42961305-d37b-44a3-b182-d9c376dfc132
- What works: grey stacked status lines ("Thinking longer", "Checking the details...", "Handing off to our flight agent...") with a "Skip" text button right-aligned on the first. Status lines as a short history, latest at the bottom, older ones fading.
- Transfer: "Skip"/"Stop waiting" as a quiet text action on the waiting line.

### Waiting — clichés
- Shimmering "Thinking..." that carries no information (Grok "Thinking • 2s" https://mobbin.com/screens/6aaee6fc-9ad0-4913-a851-ed94ceae24a7 is better because it has time; Craft "Musing..." / "Zipping..." https://mobbin.com/screens/2761c4c8-eb32-45fb-9dff-d96804ace2fa is cute and useless).
- Full-screen fake checklists for indeterminate work (Brainly https://mobbin.com/screens/7680e340-23ff-4307-8f94-1e06dc92b599, Calm Sleep https://mobbin.com/screens/52e0bf63-158b-49be-a8d6-fd6bab9c17af, BitePal https://mobbin.com/screens/b9b346a7-8a54-4825-ab5f-f6d29ea5579d).
- Purple-outlined "AI is working" cards with sparkles (Mimo https://mobbin.com/screens/d8c3f97b-e82d-4afd-a3f0-18a20efbc01f).

---

## 3. Subagents (up to four helpers in one turn, interleaving tool calls)

### 3.1 Manus — Wide Research nested card
- Running 0/50: https://mobbin.com/screens/8a153d98-64f5-4d63-a0c4-e079dd7511d5
- 14/50 with done rows: https://mobbin.com/screens/5d0f4b76-a8c3-44d5-9ef1-026be6656cbe
- 16/50 paused ring: https://mobbin.com/screens/a122d298-fe12-4027-a567-a7ec866c8c01
- 35/50 after skip: https://mobbin.com/screens/9083384c-a700-4359-8fbc-879e29c66f68
- What works: the parent step "Generate 50 posters using parallel processing" contains a nested card: header with a tool glyph, "Wide Research ›" (tappable to a dedicated view), subtitle, and at the trailing edge a **ring progress + count "16 / 50"** with a pause glyph inside the ring. Below, a scrolling window of five subtask rows, each with its own status (spinner / check / dashed ring). The parent's own steps continue above and below; parallel work is contained in one box instead of interleaving into the main list.
- What fails: five rows each with their own spinner is noise; yellow dashed rings; a ring-progress with a pause glyph is cute but two controls in 20 pt. 50 subtasks is a different scale than our 4.
- Transfer: **containment** — parallel helpers live inside one block at the point they were spawned; the block header carries an aggregate ("3 of 4 done"); the block has its own "open" affordance. Avoid per-row spinners: only one motion cue per block.

### 3.2 Perplexity — "Running tasks in parallel" with tree connectors
- https://mobbin.com/screens/70c2d0ff-7e27-41db-9f2a-1dcdd3a4b43b
- Also: https://mobbin.com/screens/4ea08f69-9f99-40a6-bc83-f003dcd20d3c
- What works: a step row with a fork glyph "Running tasks in parallel ⌄"; expanded, its children are indented with thin tree connector lines ("Loading skill research-assistant", "Loading skill office/pdf"). All rows are one line, grey, small icon, chevron. The rest of the timeline is a flat list of one-line steps.
- What fails: once collapsed, nothing tells you which of the parallel tasks is still running; no per-branch status.
- Transfer: fork glyph + thin connectors for "these happened at once"; one line per branch.

### 3.3 Muse — lane label "MAIN" in task detail
- https://mobbin.com/screens/e1abc323-7bcd-408e-b883-5ddb143b7b06
- What works: a bottom sheet for a running task: "In progress" chip, title, current action subtitle, time. Below, a mono caps lane label "MAIN" and steps under it with ring status, dotted connectors; "Running: Updating browser task / In progress"; footer "Working". The lane label implies other lanes can exist — exactly a subagent ledger.
- Transfer: mono lane labels (MAIN, HELPER 1 or the helper's short name) to separate interleaved tool calls by actor in a detail view.

### 3.4 Craft / ChatGPT Codex — collapsed groups that still say what is happening
- Craft: https://mobbin.com/screens/eb3ac53e-330d-4170-8283-a4841f6acfc4 and https://mobbin.com/screens/2761c4c8-eb32-45fb-9dff-d96804ace2fa
- Codex: https://mobbin.com/screens/fee76439-e4ce-4ff1-88fb-5f50a6bdf114
- What works: Craft "› 2 steps  Checking the current folder str..." — count and the **latest action** on the same line; the latest action text is replaced in place as work proceeds. Codex "Listed files and ran 2 commands ⌄" — a plain-language summary of a collapsed group.
- Transfer: each helper collapses to one line: "Explorer · 7 steps · Reading src/api/routes.ts". The replaced-in-place latest action is the motion; nothing else animates.

### 3.5 Cursor — To-dos card
- https://mobbin.com/screens/249c4e30-a691-4f94-92b0-a558617acdd5
- What works: "To-dos 2/4" card; done items struck through and greyed with a check; current item with a filled arrow glyph and full-weight text; pending with dashed ring. Below, grey "Editing ›" and "Edited WeatherCard.tsx +60" lines with green numbers only.
- Transfer: 2/4 count in the header; current row distinguished by weight, not colour.

### 3.6 GitHub Copilot — numbered cloud agent runs with provenance
- https://mobbin.com/screens/fe0ce7fe-ee61-40ac-8277-a2bf6a894c0d
- What works: three rows, each "Running Copilot cloud agent / Copilot cloud agent 3 (triggered by Copilot)", with timer "44s", "2 minutes ago", and a branch chip in mono. Agents are numbered and say who triggered them.
- What fails: identical titles make rows hard to tell apart; the useful difference (branch) is in the smallest text.
- Transfer: give each helper a distinct short name derived from its task; keep "started by" provenance.

### 3.7 Linear — Sub-issues group
- https://mobbin.com/screens/326f83a9-cdf3-46c7-b610-334f9dfdfe26
- Collapsed: https://mobbin.com/screens/1598facf-55ad-4ba2-9991-305fad5cdeb9
- What works: a grey grouped section "Sub-issues  2  ⌃⌄"; each child one line with Linear's status ring glyph (dashed = backlog, half-filled = in progress). Collapsed it is just the label + count. Status rings carry state in monochrome geometry with a small tint.
- Transfer: Linear's ring vocabulary (empty / dashed / partial / full) is the best grey-first status mark system seen; use it for helper rows and tasks.

### Subagents — clichés
- Interleaving every helper's tool call into the main list (v0 "Read page / Read hero / Read about..." https://mobbin.com/screens/8dbadddc-769c-4b68-952e-959cb94a8a40 is single-agent but already a wall at 8 rows).
- One spinner per sub-row (Manus).
- Avatar-per-agent mascots.

---

## 4. Threads an agent starts (child thread: origin, parent <-> child, independence)

### 4.1 Linear — "Sub-issue of" line under the title
- https://mobbin.com/screens/b64a923b-dad7-457f-aaa6-0fb31dc826c9 (dark)
- https://mobbin.com/screens/04199674-45b4-496d-90b0-553de5455c47
- What works: directly under the child's title: "Sub-issue of ◐ HBT-1: Create habit creation flow" — grey label, the parent's **live status ring**, the parent's id and title, tappable. The activity log records "set parent to HBT-1". Parent side: Sub-issues group (3.7). Both directions are one tap, and the child shows the parent's state without opening it.
- Transfer: "Started by ◐ Parent thread title" line under the child's title; the parent's status mark is live.

### 4.2 Discord — thread anchor in the parent timeline
- https://mobbin.com/screens/47edf661-a056-4b0e-a9bd-c62d0b524b8b
- What works: under the parent message, an L-shaped connector line leads to a compact card: thread title in bold, "See Thread ›" trailing, and a secondary line "There are no messages in this thread yet." The anchor sits at the exact point in the timeline where the thread was created; the card is small and does not stream the child's content into the parent.
- What fails: Discord's surrounding chrome (colour names, badges) — ignore.
- Transfer: **spawn anchor** at the point in the parent's timeline: connector + one-line card with child title, live status mark, last-activity line, "Open ›". Shows independence by summarising, not mirroring.

### 4.3 Discord — forwarded message with origin footer
- https://mobbin.com/screens/9aae3e4d-e9d7-42a6-92cd-b34b49a67fe2
- What works: "↱ Forwarded" label, quoted block with a left rule, and a footer line "#general • 6:54 AM ›" naming origin and time with a chevron to go there.
- Transfer: the origin footer as the pattern for the first item in a child thread ("Started from Parent · 10:42 ›").

### 4.4 Slack — thread header subtitle and shared-thread quote
- Thread view: https://mobbin.com/screens/b15bdfac-ad73-4ea4-afc5-67d71fd4df08
- Shared thread in DM: https://mobbin.com/screens/8b5a1928-c28e-4533-83c4-83abe1788fdb
- Reply with "Also send to #channel": https://mobbin.com/screens/98614fda-5468-4e32-a175-50bf0728f9c4
- What works: nav title "Thread", subtitle "#product-updates" (origin as subtitle). The parent message is pinned at the top of the thread, then "1 reply" divider. In a DM, a shared thread renders as a quote with footer "Thread in #product-updates | Today at 10:40 AM".
- What fails: the parent-at-top model implies the child is *part of* the parent conversation — the opposite of independence.
- Transfer: nav subtitle naming the origin. Do NOT pin the parent's message at the top of the child; show the brief/prompt the child was started with instead.

### 4.5 OpenPhone — "Thread in Primary" + "Go to conversation"
- https://mobbin.com/screens/f8d58162-b5a5-4ef5-9180-5f82ccc59bee
- What works: title "Thread in 💡 Primary", subtitle "1 reply: You"; the overflow menu's first item is "Go to conversation". An explicit way back that does not depend on the navigation stack.
- Transfer: a "Go to parent thread" item in the child's menu, plus the tappable origin line; works when the child was opened from the list, not from the parent.

### 4.6 Notion — location pill in the nav bar
- https://mobbin.com/screens/aca6f562-a565-4e3d-bd59-5a4e6675857e
- Path as subtitle in lists: https://mobbin.com/screens/8897295c-5351-4edf-9418-3d12fd7bef40
- What works: centre of nav bar is a grey capsule "🔒 Private ›" naming where the page lives; tap to navigate up. In list rows, the parent path "To do list / Need to do" sits under the title as a subtitle.
- Transfer: in the thread list, child threads carry "from Parent title" as a subtitle; in the child, the nav can carry a small origin capsule.

### 4.7 Cursor / GitHub — agent lists
- Cursor All Agents: https://mobbin.com/screens/1066acb9-1146-46e2-b56d-3381cc6899fd
- Cursor running row "Setting up environment": https://mobbin.com/screens/187360d9-80d0-462f-b2e8-cf9979b116ce
- GitHub Copilot sessions: https://mobbin.com/screens/1bbb638a-0ea1-4ad9-9fb2-e7c6b5640983
- What works (Cursor): sections Pinned / Recents / Drafts; leading 6 pt dot (blue = unread, grey = read); subtitle meta in grey "Open · +273 −127 · calendar-todo" with a tiny PR glyph; a running agent's subtitle is its live action ("Setting up environment") with an animated dot cluster in the leading slot. Trailing relative time. Dead calm.
- What works (GitHub): "SLMobbin / padel-score-counter #11" context line above the title, status chips "Draft", "+91 −10", "Completed".
- Transfer: child thread rows show the live action as subtitle while running and "from Parent" otherwise; the leading slot is the only animated thing.

### 4.8 Gemini Deep Research / Mindtrip — hand-off message
- Gemini: https://mobbin.com/screens/8fd62687-58f7-49fd-bfa9-3c1119cb3a53
- Mindtrip: https://mobbin.com/screens/42961305-d37b-44a3-b182-d9c376dfc132
- What works: the assistant says in plain words that work continues elsewhere ("OK, starting now... feel free to leave this chat") and leaves a card that is the handle to it. Mindtrip "Handing off to our flight agent...".
- Transfer: the spawn anchor's first line can be the agent's own one-line reason ("Started a thread to migrate the DB schema").

### Child threads — clichés
- Reply-thread model (Slack/Meetup https://mobbin.com/screens/8ab0b5a2-76ee-4c8d-89e0-a33fcb1f890d) with the parent message pinned on top — implies dependence.
- "N replies" counters as the only link (Fanatics https://mobbin.com/screens/5b18817c-a54a-4e32-a878-da4804211708, Grok Bot "3 replies ›" https://mobbin.com/screens/34a4b33a-b684-493f-84c1-1f9a83fdc159): count without state.

---

## 5. Error / empty states noticed
- GitHub "Failed after 20s" header subtitle + red x on the one failed step, later steps shown as skipped (slashed circle): failure localised, not shouted. https://mobbin.com/screens/cf2cc5a8-b2e8-4037-acaa-5fd3e08c5b6f
- Grok Bot inline "⚠ Google Calendar didn't finish connecting" + black "Retry" inside the card where the failure happened: https://mobbin.com/screens/5b94ba68-4593-4c90-b06a-a47a0b668a59
- Bevel "Something Went Wrong / ... / ↻ Retry" plain text in the timeline: https://mobbin.com/screens/ce3d6d39-0356-43a0-be24-cd8bcf302c6f
- Bad: GitHub Copilot yellow-wash error bubble https://mobbin.com/screens/5df22f1d-d7b4-4d81-aee0-241b4d94b11f ; Wysa modal alert https://mobbin.com/screens/7d6e310a-f1ca-42cc-8a57-6d87ac5dc6c7
- Empty: GitHub Copilot "Delegate tasks to... cloud agent / Let Copilot work independently in the background..." https://mobbin.com/screens/9a8f5910-5055-4f8c-a80b-5455e50320af — one sentence that explains independence; Discord "There are no messages in this thread yet." inside the anchor.
- Muse task result sheet "Succeeded / Close" with a full plain-text account of what a background job did: https://mobbin.com/screens/ed0e85d9-179e-408b-92ab-4e245407d98e

---

## 6. Synthesis — patterns worth stealing vs avoiding

Steal:
1. Stable action slot whose verb changes with state (GitHub Cancel -> Re-run).
2. Two presences for a running thing: inline anchor where it started + docked capsule while it runs (Evernote, Fabric, TextNow).
3. Elapsed time as the sign of life ("Working for 21s", "02:25", "0:10"), not shimmer.
4. Different nouns for different waits, each in its own slot (Manus: Thinking vs waiting for reply vs step timer; Copilot: Queued vs Working).
5. Containment of parallel work in one block with aggregate count (Manus 16/50, Cursor To-dos 2/4).
6. Collapsed group lines that keep the latest action visible (Craft) or summarise in words (Codex).
7. Linear's status-ring geometry; "Sub-issue of ◐ Parent" under the title.
8. Discord's spawn anchor at the creation point in the parent.
9. Stopped/finished objects collapse to a one-line record (ChatGPT "Research stopped").
10. Late-appearing wait affordance ("Taking too long? Skip").

Avoid:
- Spinner per row; percentages for unknown durations; invented ETAs.
- Filled red Stop/Cancel pills; tinted banners for errors/limits.
- Cards-per-line log viewers; "Copy all" on unbounded logs.
- Interleaving helpers' tool calls into the main list.
- Pinning parent content at the top of the child thread.
