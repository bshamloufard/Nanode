# Research notes: background tasks, helpers (subagents/forks), agent-started threads, waiting state, log viewer

Phone client for cloud coding agents. Calm grey material UI, colour only as a small status mark, monospace for machine output, motion only to explain state, Reduce Motion respected.

Method: Exa (web_search_exa / web_fetch_exa) and Parallel (web_search / web_fetch), queries kept generic. Dates below are as published; "today" is 2026-12-09. Parallel rate-limited a few times; those searches were retried or done on Exa.

---

## 1. Background tasks (processes the agent leaves running)

### Claude Code (CLI, desktop, web/mobile)
- Docs, interactive mode: background Bash via `run_in_background` or Ctrl+B; a command that hits its timeout is *moved* to the background instead of killed; output goes to a file; tasks have IDs; auto-killed past 5 GB output. `/tasks` (alias `/bashes`) lists and stops running shells and subagents, including finished subagents. Ctrl+T is the to-do list, explicitly "not the background-task view". https://code.claude.com/docs/en/interactive-mode
- Tools reference: after a user stops a task from `/tasks` or a connected client, "Claude moves on instead of waiting for it". Unattended/cloud sessions give background commands a time limit (30 min default, up to 2 h); stop notice text is explicit ("was stopped after reaching its background time limit"). The moved-to-background result states why ("did not complete within its 120s timeout and was moved to the background") and that a `cd` inside it does not carry over. https://code.claude.com/docs/en/tools-reference
  - Lesson: the system tells the *model* precisely what happened. The UI should say the same things to the user (moved to background, stopped by you, hit time limit, exited N).
- Agent view (`claude agents`): one row per session grouped by state (Pinned, Needs input, Working, Ready for review, Completed). Icon *colour* = state, icon *shape* = process alive vs exited vs sleeping loop. Shell jobs (`!cmd`) show "the most recent line of output as its status"; Space peeks without attaching. Row summaries update at most every 15 s from recent output, model rewrites summary at turn end. https://code.claude.com/docs/en/agent-view
  - Lesson: separate *state* (colour) from *liveness* (shape). Last output line as a row's status is a proven, cheap progress signal.
- Desktop app Code tab: "Background tasks" pane lists subagents, background shell commands, dynamic workflows; click entry to see output or stop. Session details panel has a card for "running servers and background tasks". https://code.claude.com/docs/en/desktop , https://www.heropy.dev/en/p/hERO4L
- Cloud sessions: if the VM is reclaimed for inactivity, conversation is restored but background shell commands and subagents are not; Claude is told which stopped. https://code.claude.com/docs/en/claude-code-on-the-web
  - Lesson: a task row needs a terminal state "lost when machine slept" distinct from "exited" and "stopped by you".
- Remote Control: connecting device "shows any subagents and workflows the session already has running in the background. Stop one of them from the device, and Claude Code stops that task on your machine." https://code.claude.com/docs/en/remote-control

Failures (evidence):
- Desktop marks session idle/completed and fires "task complete" notification while a background task + Monitor is still running; "status is derived from turn state rather than from background-task state". https://github.com/anthropics/claude-code/issues/102690
- A background subagent parks forever "waiting on 2 shells" because a dev server or hung ssh never exits; no way to hand back without waiting. https://github.com/anthropics/claude-code/issues/111840
  - Lesson: long-lived servers must not count as "things the turn is waiting for". Distinguish *service* (expected to run forever, e.g. dev server) from *job* (expected to exit, e.g. test run).
- Model burns 8 consecutive "I'm still waiting" turns polling a background agent. https://github.com/anthropics/claude-code/issues/89191
  - Lesson: waiting must be a UI state, not chat text.

### OpenAI Codex
- `/ps` (PR #8279) lists background terminals ("UnifiedExecSessions", to be renamed BackgroundTerminals). Docs: "each background terminal's command plus up to three recent, non-empty output lines so you can gauge progress at a glance." https://github.com/openai/codex/pull/8279 , https://learn.chatgpt.com/docs/developer-commands
- ChatGPT iOS 1.2026.286 (2026-10-22): "View and stop background commands using the new pill above the composer." 1.2026.237: Priority view (running, unread, awaiting you on top); long-running tasks show live working time. 1.2026.307: expanded command cards show the full command and more output. 1.2026.314: word-wrap toggle per code block/diff. https://learn.chatgpt.com/docs/changelog
- Open Codex fork / issue #22099: argues against "Waiting for background terminal..." blocking the composer; proposes separating (1) foreground model activity, (2) background activity, (3) a task panel with Tasks / Subagents / Terminals; terminal detail = status, elapsed, command, recent output tail, stop. https://github.com/openai/codex/issues/22099

### Cursor
- Cloud agents have VMs; agents can share a running app via preview card (iOS 1.9.0: screenshot + title, tap Preview opens desktop view). https://cursor.com/docs/release-notes/mobile
- Cloud Agents release notes: environment build logs "no longer show raw color codes" (ANSI leakage was a real bug). https://cursor.com/docs/release-notes/cloud-agents

### Amp
- Thread panes for orb/runner threads: Changes, Portals ("web servers running in an orb"), Files, Terminal. https://ampcode.com/docs/threads
  - Lesson: a dev server is presented as a *portal* (a reachable URL), not as a log. Good model for "service" tasks.

### Conductor
- "Actions" (Run button) start servers/watchers per workspace; Run mode Concurrent vs Nonconcurrent (starting one stops the others' when they share a port). Stop = SIGTERM to process group, SIGKILL after 5 s; descendants that escape the group survive and hold ports. https://www.conductor.build/docs/reference/scripts
  - Lesson: "Stop" is a two-step process worth reflecting: "Stopping…" then "Stopped" or "Killed after 5 s". Orphaned ports are a real failure mode.

### Warp
- Full Terminal Use: agent attaches to a live PTY (dev server, psql); user can Take over / hand back. Prompts sent while the agent drives a long-running command it started are *queued* "(queued until the command finishes)". https://docs.warp.dev/agents/capabilities/full-terminal-use/

### Devin
- Shell command history with output preview, copy, and time-travel (future commands greyed). Recent changelog: "Live shell output streams into the session while a command runs"; "Terminal cards follow the newest output instead of the oldest". https://docs.devin.ai/work-with-devin/devin-session-tools , https://docs.devin.ai/desktop/changelog-next

### Zed
- Terminal tool cards embed the command output; setting `expand_terminal_card` (default true). Users turning it off still complain "card headers still show the full command word-wrapped (a one-line shell loop takes 4 lines)". https://github.com/zed-industries/zed/discussions/49452
  - Lesson: on a phone, the command line itself must be truncated to one line with a tap-to-expand; never word-wrap commands in a summary row.

---

## 2. Subagents and forks (helpers inside one turn)

### Claude Code
- Grouped agent display (v2.0.51): "Running 3 agents… (ctrl+o to expand)" with a tree: `├─ type (description) · N tool uses · Nk tokens`, and under each a single `⎿ last tool: summary` line; same-type agents get a grouped label; "X agents finished" on completion. https://changelogs.core-directive.com/v/2.0.51/e/grouped-agent-display , source mirror https://github.com/zackautocracy/claude-code/blob/4b9d30f7/src/tools/AgentTool/UI.tsx
  - `extractLastToolInfo` collapses trailing consecutive reads/searches into a summary ("read 3 files"); otherwise "ToolName: summary". Condensed mode when the terminal is too short ("In progress… · N tool uses · tokens") to avoid flicker.
- Failures:
  - Parent says "Running 3 agents…" while two children say Done; a child waiting on approval is invisible in compact mode. https://github.com/anthropics/claude-code/issues/45640
  - Same-colour rows hard to scan with 3+ agents (feature requests for per-type colour). https://github.com/anthropics/claude-code/issues/34582
  - "Task tool lacks transparency" (2025) and "UI for subagent execution transparency": black box until done. https://github.com/anthropics/claude-code/issues/3978 , https://github.com/anthropics/claude-code/issues/5974
  - Background subagents: ~18 min of silence; the user later clarified the model "doesn't report when it should, and performs reporting when it shouldn't" — ask is to report at information-bearing moments (premises, first draft, blocker, result). https://github.com/anthropics/claude-code/issues/95730
  - Resumed background subagent renders as raw JSON + spinner for 20–50 min; user thought it hung. https://github.com/anthropics/claude-code/issues/93724
  - Nested background subagent panel showed prompt + spinner for 20+ min while it wrote 2.3 MB of transcript; "user concluded the run had stalled and nearly stopped a long-running job that was healthy". https://github.com/anthropics/claude-code/issues/108957
  - iOS app: tapping a subagent rendered the *parent's* launch tool call and leaked internal metadata (agent id, host path) instead of the child transcript. https://github.com/anthropics/claude-code/issues/81930
  - VS Code extension shows full subagent transcript inline with no collapse; CLI/desktop show a summary. https://github.com/anthropics/claude-code/issues/77326
  - No UI place shows a subagent's model; subagent view shows the parent's model. https://github.com/anthropics/claude-code/issues/97634 , https://github.com/anthropics/claude-code/issues/77655
  - HN "Claude Code is being dumbed down?" (1085 pts): collapsing to "Read 3 files" angered users; a screen-reader user: options became "no information" or "all information"; the middle ground (inline paths/patterns) was the accessible one. Boris (team) frames it as progressive disclosure as trajectories get longer. https://news.ycombinator.com/item?id=46978710
- Forks: `/fork` copies the conversation into a new *background session* (you stay); `/branch` copies and switches you into it; `/subtask` = helper with same history that reports back. Fork copy is told to use its own worktree. https://dailybetterment.com/claude-code-fork/ , https://www.memorylake.ai/en/blogs/claude-code-fork-vs-branch

### Codex
- Subagents docs: "Agent thread" = where a subagent works; "Open a subagent thread from the activity shown in the main thread". Subagents panel: read-only **Active** and **Done** lists with name, duration, one-line result ("Model api audit 2m — Audit complete; no endpoint compatibility issues were found."). IDE: active subagents appear *above the composer*, expandable, stop-all. CLI: `/subagents` switch; approval overlay shows the *source thread label* and `o` opens it before approving. https://developers.openai.com/codex/concepts/subagents , https://spybara.com/openai/codex/history/docs/en/2026-10-12-2301..2026-10-13-2301/subagents/
- ChatGPT iOS: "Tap a sub-agent's name in task activity to open its conversation" (1.2026.293); "subagent indicator counts only agents that are still working or waiting. Open Subagents from the task menu to revisit finished agents and see which model and reasoning level each used" (1.2026.314); "stable identicons for background subagents" (2026-05); fixed "spawned subagents appearing as top-level task rows". https://learn.chatgpt.com/docs/changelog
- Failures: Codex App main-thread subagent list omits agents, expand arrow vanishes or snaps shut; "Completed sub-agents remain under Running until opened" (#38533). https://github.com/openai/codex/issues/18252
- TUI: sidebar chooser gets a Subagents section with spawn tree and status; explicit outcomes (Completed/Stopped/Failed) retained through idle/unloaded updates. https://github.com/openai/codex/pull/62149 ; `/agents` dashboard groups by status, keeps first-seen ordering stable "so live activity does not move rows under the user's selection". https://github.com/openai/codex/issues/22321
  - Lesson: rows must not reorder while running. Stable order + stable identity mark.

### Cursor
- Cloud Agents release notes: "Subagent progress shows up live in the parent agent… stream in under the parent's task as they happen" (Oct 5 wk). "Subagent pages on the web point you back to the parent agent… follow-up box is replaced with a note that subagents can't take follow-ups and an Open parent agent button"; opened subagents no longer appear as separate sidebar agents (Oct 26 wk). "an agent waiting on a background subagent shows as waiting instead of idle"; subagent calls appear as soon as issued; stopping no longer leaves subagents stuck as running (Nov 9 wk). "When the agent you have open is idle but agents under it are still working, its header says 'Waiting on' those agents" (Oct 12 wk). https://cursor.com/docs/release-notes/cloud-agents
- Forum bug: clicking a running subagent card opened a tab stuck on "Loading Chat" until it finished; staff workaround "watch progress in the parent chat. The subagent card there keeps its live status (Waiting for subagent, todos counter, current thought)". Later: subagents displayed as stopped while working; an interrupted subagent couldn't be opened, risking hours of work. https://forum.cursor.com/t/the-chat-with-the-subagent-wont-load-until-the-subagent-is-finished/166872
- Forum: generic "Planning next moves" / "Taking longer than expected" give no signal for 2–5 min; asks for last tool name + elapsed seconds. https://forum.cursor.com/t/make-agent-status-spinner-informative-last-tool-elapsed-time/156023

### Amp
- Subagents (Task, Read Thread) "work in isolation… you can't guide them directly"; main agent gets their final summary; follow-up tasks to the same subagent show "as its own subagent step in the thread". Removed Fork (Jan 2026) in favour of handoff + thread mentions; later also removed handoff (per update note); recommends new thread + mention by URL. https://ampcode.com/docs/models-and-subagents , https://ampcode.com/news/stick-a-fork-in-it
  - Lesson: a product that tried forks decided they were UX debt; provenance by explicit reference was simpler.

### Factory
- Custom droids run non-interactively; AskUser disabled, cannot spawn subagents; return one final report; background by default with task_id. Session list shows forks "directly under the session they came from, marked with ↳"; `/tree` renders the fork family with `← current`. https://docs.factory.com/harness/subagents , https://docs.factory.com/droid-cli/cli-reference
- Workstreams: Agents tab grouped **Waiting on you / Working / Idle**; each row = name, latest activity, PRs. "If you redirect an agent directly, tell the orchestrator as well so its plan stays current." https://docs.factory.com/workstreams/steer

### Zed
- Discussion: subagent steps skipped in render → "single frozen stream"; later, all subagent tool calls land interleaved in one stream "not associated with any particular subagent". Proposal: one compact card per subagent "→ Subagent #1: research auth flow ◷ 4.2s · 8 tool calls · returned summary [Open ↗]". https://github.com/zed-industries/zed/discussions/49452 , https://github.com/zed-industries/zed/discussions/57481

### OpenCode / T3 / others (evidence of the same failure everywhere)
- OpenCode: parent looks "loading" forever while a subagent waits for user input or a hung webfetch; must manually enter child sessions. https://github.com/anomalyco/opencode/issues/10802 ; feature request listing name/state/elapsed/current step. https://github.com/anomalyco/opencode/issues/22233
- VS Code Agents window: subagents run 15+ min, parent "appears idle or stuck"; asks for "Reviewing tests · GPT-5 · 12m 34s", explicit waiting/blocked/approval states, "indication when no meaningful progress has happened for some time", duplicate-work warning. Repro: 786 s, 26 tool calls, no last-activity timestamp. https://github.com/microsoft/vscode/issues/326533
- VS Code Claude extension with agent teams: "stare at the token counter going up and hope"; asks for "3 agents running (2 active, 1 idle for 4min)". https://github.com/anthropics/claude-code/issues/46076

### Design write-ups on parallel display
- LukeW, Agent management interface patterns: kanban, dashboard, inbox, task list; inbox breaks at volume; hierarchical lists hide relevant collapsed children. https://www.lukew.com/ff/2106/agent-management-interface-patterns
- CS2680 student roundup: "Subagents as a team" (row of cards above conversation; composer still replies to main session); Patchwork lanes (13 reads → one group; "Steps needing attention"); Fork View (log splits into columns; cost as lower bound "≥$0.2496" while streaming); Swimlanes on a time axis. https://blog.cs2680.com/2026/assignment1/top-designs/
- Agent lanes component: lanes work for 2–6 agents (~560–670 px wide); "Many agents, past eight or so: the lanes get too thin". https://brunodelorence.com/components/agent-lanes , https://www.affectui.com/guides/multi-agent-ui-react
- VibeStack: three altitudes (fleet / run / step); "Over-animation… degrades an operator's ability to spot the one anomaly"; "Fake progress… teaches operators to distrust every indicator"; inbox you're pulled back to. https://usevibestack.com/blog/ui-for-multi-agent-systems
- subagents-plus mod for Claude Code: per-agent row with "a live line saying what the agent is doing right now: the tool it is in and for how long", band above prompt with elapsed + 2-min activity sparkline that closes 10 s after last finishes; timeline swimlanes. https://github.com/algonormative/subagents-plus

Takeaway: at 2–4 helpers on a ~390 pt phone, true time-axis swimlanes are too thin; a fixed set of one-line rows (one per helper) with last tool + elapsed + count is the convergent answer (Claude grouped tree, Codex Active/Done, Factory Agents tab, Cursor card).

---

## 3. Threads an agent starts (child thread, own machine)

- Amp Agent to Agent: agent starts a thread in an orb; "gets its own conversation, context window, working copy, and orb. It does not share uncommitted files automatically"; "report back when it finishes"; explicit file transfers. Guidance: keep in-thread when constant coordination; use another agent when "the work has a clear result and can proceed independently". https://ampcode.com/docs/orbs/agent-to-agent
- Amp Threads: every thread has a URL; sidebar: Running first, then Waiting (on schedule/event, snoozed), Inactive, Archived. `thread: switch to parent`, `thread: map` (top-down view of threads connected by mentions/handoffs/forks; patterns: hub-and-spokes, chain). Commits carry `Amp-Thread-ID`. https://ampcode.com/docs/threads , https://ampcode.com/news/thread-map
- Devin managed Devins: coordinator spawns children each on own VM with own session link; "Parent and child sessions are now grouped together in the sidebar, so child sessions stay nested under their parent regardless of sorting or filtering". Coordinator is woken when child finishes or needs input. Dynamic workflows: panel shows phases, agents, live status; open any agent's session. https://docs.devin.ai/work-with-devin/advanced-capabilities , https://devincentral.com/continuity/cloud/2026-w12 , https://docs.devin.ai/work-with-devin/dynamic-workflows
- Warp orchestration: "orchestration pill bar above the agent view header shows one pill per child with a live status badge… click the parent pill — or the breadcrumb that replaces the pill bar while you're viewing a child — to return." Notifications fire on the parent only "so the mailbox doesn't get cluttered with per-child status churn". Critical gotcha: "The parent's own status reflects only its work — a parent can finish successfully while a child is still running or has failed." https://docs.warp.dev/platform/managing-cloud-agents/ , https://docs.warp.dev/llms-full.txt
- Cursor: subagent page → "Open parent agent"; subagents can't take follow-ups. Projects (coordinator + workers): Working pill shows dots; "Input Needed" with count when any worker needs you; Live Activity row shows "3 working". https://cursor.com/docs/release-notes/cloud-agents , https://cursor.com/docs/release-notes/mobile
- Claude Code Projects (coordinator threads) HN thread: team: threads "bubble up information and questions to the main thread"; complaint: "Threads in the current UI aren't easy to track… if you want to know what they're doing you're supposed to ask your coordinator. That's crazyville"; "they fire off threads which I have NO visibility at all into"; approval relayed via coordinator was rejected ("the approval reached me through the coordinator, not from you in this thread"); "keeping track of all of the parallel threads… I must traverse the entire tree to spot them". https://news.ycombinator.com/item?id=50492141
- Codex: subagent threads open from the main thread's activity; fixed bug where spawned subagents appeared as top-level task rows on iOS. https://learn.chatgpt.com/docs/changelog
- Claude desktop: Claude can list/read/message other sessions ("tell the payments session the schema changed"). https://code.claude.com/docs/en/desktop

### Linked-conversation conventions outside coding agents
- Slack threads design journey: replies in channel made channels *harder* to read; "Hiding replies from the channel content turned out to be the single most meaningful change"; then All Threads view; then Broadcast ("Also send to #channel") as the opt-in escape hatch; one level of nesting only (multi-level was confusing). https://slack.design/articles/threads-in-slack-a-long-design-journey-part-2-of-2/ , https://slack.engineering/weaving-threads/
  - Complaint: "Also send to #channel" checkbox overused by new users, made channels unreadable. https://davechen.net/2017/01/slack-threads-review-how-to-use/
- Linear sub-issues: parent shows "Sub-issues" section with an `n/m` progress count; sub-issue inherits team/priority/project; optional parent auto-close when all subs done. https://linear.app/docs/parent-and-sub-issues
- ChatGPT branching: "Branch in new chat" from any message; branched chats appear titled "Branch" in projects; web only (as of Nov 2026). https://help.openai.com/en/articles/6825453-chatgpt-how-to-use-chatgpt , https://help.openai.com/en/articles/10169521-using-projects
- Claude.ai hides its branch tree behind tiny "‹ 2/3 ›" arrows; third-party extensions exist purely to show the tree. https://chromewebstore.google.com/detail/claude-branch-viewer/agflidkkhgfpiknnpneoigmdjpcofeol
- Factory: forks under source session with `↳`, one column for chains, indent only where a session has >1 fork. https://docs.factory.com/droid-cli/cli-reference

Takeaways for problem 3:
1. Child has a back-link to the *exact message* that started it (not just the parent thread).
2. Parent shows the child as one live card, never the child's content (Slack lesson).
3. Parent status must not imply children are done (Warp gotcha) — "1 thread still running" on parent.
4. Independence must be stated in words once (own machine, own files, doesn't block this thread) — Amp's docs had to spell it out.
5. One level of visible nesting; deeper descendants flatten into the family (Slack one-level lesson; Factory indent rules).

---

## 4. Waiting state ("waiting", not "thinking"/"stuck")

Evidence that conflating states is the #1 cross-product bug:
- Claude desktop: idle/completed + completion notification while background work runs. https://github.com/anthropics/claude-code/issues/102690
- T3 Code: Antigravity parent shows "Thinking" for hours while parked on subagent/schedule; only subagent waits had a dedicated label (`waitingOnSubagentsLabel`), everything else fell back to "Thinking". https://github.com/pingdotgg/t3code/issues/40551
- T3 Code: sidebar shows "Working" with blue spinner for an hour while the thread is only parked on background work; ask: show "Waiting" + badge with count of pending background tasks. https://github.com/pingdotgg/t3code/issues/20959
- T3 Code: Grok turn held open by stalled subagent; queued messages don't send; steering only supersedes. https://github.com/pingdotgg/t3code/issues/17159
- OpenCode desktop: parent reads idle for ~7 min while child runs (setting "Background activity: Hidden"). https://github.com/anomalyco/opencode/issues/65057
- Antigravity: "Waiting for subagent…" pill persists after all workers parked idle. https://discuss.ai.google.dev/t/bug-status-pill-persistently-displays-waiting-for-subagent-when-swarm-workers-are-parked-in-idle-state/202189
- herdr (agent multiplexer): Claude pane with background subagent reads idle; Claude footer shows `· 1 shell · ← 1 agent · ↓ to manage`. https://github.com/herdrdev/herdr/issues/5004
- Cursor fixed the same: "an agent waiting on a background subagent shows as waiting instead of idle"; header "Waiting on" those agents. https://cursor.com/docs/release-notes/cloud-agents
- Codex fork: avoid blocking "Waiting for background terminal..."; foreground "Working" only when the model is active. https://github.com/openai/codex/issues/22099

State model that falls out (derive, don't guess):
- Thinking/writing: model is streaming tokens.
- Running: a foreground tool call is executing (name it: `pnpm test`).
- Waiting on: turn ended or is blocked, but held by named background work (tasks, helpers, child threads the agent asked to hear from). Name the thing; show count.
- Needs you: approval / question. (Codex shows the source thread label on an approval.)
- Idle: nothing pending. Services (dev servers) running do not prevent Idle; show them separately as "serving".
- Quiet / no output for N min: a sub-state of Running/Waiting computed from last activity, the honest stand-in for "stuck" (VS Code #326533 asks for exactly this).

Apple guidance relevant:
- Progress indicators: "Keep progress indicators moving… People tend to associate a stationary indicator with a stalled process"; "If a process stalls… provide feedback"; prefer determinate; avoid vague words like "loading"; consistent location; offer Cancel. https://developer.apple.com/design/human-interface-guidelines/progress-indicators.md
  - Tension with our calm constraint: an elapsed-time counter that ticks is "moving" without decorative animation and survives Reduce Motion.
- Motion: purposeful; "Make motion optional… avoid using it as the only way to communicate important information". https://developer.apple.com/design/human-interface-guidelines/motion.md
- Reduced Motion criteria: spinning/scaling are triggers; "auto-advancing… or any other ongoing motion, consider stopping"; keep meaning-bearing transitions but swap to dissolve/highlight fade. https://developer.apple.com/help/app-store-connect/manage-app-accessibility/reduced-motion-evaluation-criteria/

---

## 5. Log viewer (polled, MB-scale, ANSI)

Platforms:
- GitHub Actions: engineering post on virtualization (variable-height wrapped lines, clusters of 50 lines, per-step virtualized lists caused nested scrollbars, selection lost on virtualized DOM). https://github.blog/engineering/architecture-optimization/how-github-actions-renders-large-scale-logs/
  - Streaming backscroll: running job shows last 1,000 lines on open (2024). https://github.blog/changelog/2024-04-30-github-actions-ui-improvements
  - Streaming logs truncated at ~4 MB until job ends — "wait for our long-running test suite to finish before we can see… which test failed". https://github.com/orgs/community/discussions/127903
  - "This step has been truncated due to its large size" shows only the *head*; ask to show tail. https://github.com/orgs/community/discussions/118591
  - Auto-scroll-to-bottom on open is "borderline unusable"; "race with autoscroll"; HN: "impossible to 'catch' the view"; search matches but doesn't scroll to them. https://github.com/orgs/community/discussions/156188 , https://news.ycombinator.com/item?id=26582263 , https://github.com/orgs/community/discussions/89879
- Vercel build logs: red/yellow highlight for errors/warnings; truncated over 4 MB; click timestamp → line permalink `#L6`, shift-click range `#L6-L9` (≤2000 lines). https://vercel.com/docs/deployments/logs
- Render: level icon hidden for info until hover (only non-info lines get a mark); Live tail toggle; click line for detail; tutorial: "The first error is almost never on the last screen… scroll up". https://render.com/docs/logging , https://render.com/changelog/improved-logs-ux-in-the-render-dashboard-and-cli , https://render.com/tutorials/when-deploys-go-wrong/reading-render-logs
- Railway: filter bar per deployment (`level=error`), View in context. https://docs.railway.com/observability/logs
- Buildkite: `---` collapsed group, `+++` expanded, `~~~` de-emphasized, `^^^ +++` re-open previous group on failure; failing group auto-expands; renders only last 2 MB on the page (tail, not head); `f` next failure, `j` follow; group sidebar by state puts "Waiting for input"/failed first. https://buildkite.com/docs/pipelines/configure/managing-log-output , https://buildkite.com/docs/pipelines/build-page
  - Complaint: failing group auto-expands even when it's a de-emphasized cleanup group. https://forum.buildkite.community/t/change-log-group-expand-behavior-on-failed-jobs/2775
- Devin: terminal cards "follow the newest output instead of the oldest". https://docs.devin.ai/desktop/changelog-next
- Cursor: build logs "no longer show raw color codes". https://cursor.com/docs/release-notes/cloud-agents

Component-level conventions (consistent across many log viewer libraries):
- Follow by default; any user upward scroll pauses; pause detection must happen on the gesture, before scrollTop changes, or a fast stream snaps the view back; ignore programmatic scroll corrections; resume only on clear signal (reach bottom, End, pill tap). "N new lines" pill overlays rather than inserts. Footer reads Live / Paused. https://wingo-ui.com/blog/react-log-viewer , https://monarchui.dev/components/log-viewer/
- Ring buffer cap with top notice "Showing the latest N lines. M older lines were dropped"; keep reader's line stable when old lines evict. Truncate giant lines (2,000 chars + "show more"); wrap toggle; search must cover unrendered lines; match count streams in. https://completefrontend.com/system-design/problems/log-viewer
- Severity text first, colour second. https://monarchui.dev/components/log-viewer/

iOS terminals:
- Termius praised for touch selection and scrolling; Blink selection "clumsy" on iPhone; mosh has no scrollback by design; iOS suspends sockets in background. https://news.ycombinator.com/item?id=29081008 , https://github.com/blinksh/blink/issues/597
- Recurring complaints across iOS terminals: keyboard can't retract (half screen), can't zoom dense agent output, tmux scroll broken, rotation disconnects, text selection broken. https://shelldrop.sh/blog/best-ios-terminal-app/
- Moshi docs: phone scrolling is three different things (view, in-app buffer, host history); oldest lines fall off; "new output keeps arriving at the bottom; you stay where you are". https://getmoshi.app/docs/scrolling

Implications for our log screen:
- Open at the tail, following, with an explicit Live/Paused state; never auto-scroll a finished log to the bottom if the job failed — jump to first error instead (Render, Buildkite).
- Poll by byte offset; show size ("2.4 MB · 38,210 lines"); hold a capped window on device; fold the middle with a visible marker and server-side search.
- Treat `\r` progress bars as overwriting a single line; strip cursor-movement escapes; map ANSI red/yellow to the gutter status mark, drop other colours (keep bold).
- Wrap toggle (default wrap on phone), pinch or Dynamic Type for size; line permalink.

---

## 6. Ongoing work on iOS: Live Activities, notifications

- HIG Live Activities: defined start and end, ≤8 h; "Update a Live Activity only when new content is available"; "Alert people only for essential updates"; "prefer a single Live Activity that uses a dynamic layout and rotates through events" over many; end immediately when done, custom dismissal 15–30 min; compact must fit a 28 pt circle in limited width; tap opens the exact place. https://developer.apple.com/design/human-interface-guidelines/live-activities.md
- `staleDate` lets the view show content is out of date. https://developer.apple.com/videos/play/wwdc2026/223/
- Cursor iOS Live Activity: multi-agent summary on one line; Project row shows "3 working" instead of a timer; waiting-on-you shows Input Needed dot + elapsed; finished shows checkmark + total duration; hides timer instead of truncating in a narrow island. https://cursor.com/docs/release-notes/mobile
- GitHub Mobile Live Activities for agent sessions: states In progress / Completed / Failed / Cancelled; first notification includes "Disable Live Updates". https://github.blog/changelog/2026-02-26-github-mobile-track-coding-agent-progress-in-real-time-with-live-notifications/
- Codex iOS: worktree setup progress in a Live Activity; open completed tasks from notifications. https://learn.chatgpt.com/docs/changelog
- Warp: notification mailbox with All/Unread/Errors; toasts ≤2 at a time; tab icons working/blocked/completed/errored. https://docs.warp.dev/llms-full.txt

---

## 7. Other agent products, brief
- Jules: plan → approve → activity feed with mini diffs; pause; final summary card. https://jules.google/docs/running-tasks/ , https://jules.google/docs/code/
- Replit: task board Drafts / Active (incl. Queued) / Ready / Done; each task isolated copy; explicit states with icons (Draft, Active, Queued, Ready, Applying, Done, Archived, Cancelled). https://docs.replit.com/features/agent/task-board , https://docs.replit.com/features/agent/task-lifecycle
- Manus: collapsed "computer" dock with live thumbnail, status dot, timer, step counter "1/3"; scrubber + "jump to live". https://gist.github.com/shrisukhani/8be582bd748acf79de9c814bb557d950
- GitHub Copilot cloud agent: Agents tab; redesigned session logs "Similar tool calls are grouped together, reducing noise"; bash commands visible; mobile has native session logs, stop running session; commits link to session logs. https://blog.github.com/changelog/2026-01-26-introducing-the-agents-tab-in-your-repository/ , https://github.blog/changelog/2026-04-01-github-mobile-stay-in-flow-with-a-refreshed-copilot-tab-and-native-session-logs/ , https://docs.github.com/en/copilot/how-tos/use-copilot-agents/cloud-agent/track-copilot-sessions
- Zed: Threads sidebar by project, status per thread; Terminal Threads beside agent threads. https://zed.dev/docs/ai/parallel-agents
- Conductor: workspace = branch = worktree; processes per workspace; Checks tab. https://www.conductor.build/docs/concepts/workspaces-and-branches

Not researched in depth (time): Lovable/v0 build logs, Xcode Cloud, Telegram topics, GitHub "forked from" (convention: small grey "forked from owner/repo" line under the title — general knowledge, no source fetched).

---

## 8. Synthesis: what demonstrably fails

1. State derived from the turn, not from pending work → idle/complete/"Thinking" lies (Claude desktop, T3, OpenCode, Antigravity, herdr, Cursor before fix).
2. Spinner with no last-activity time → healthy work killed, stalled work ignored (Claude #108957, #93724, VS Code #326533, Cursor forum).
3. Child transcript inlined into parent → unreadable stream (Zed, VS Code extension); or the opposite, nothing at all (Claude Task tool 2025, Projects HN).
4. Aggregate header contradicts children ("Running 3" with 2 Done); child's question hidden in collapsed view (Claude #45640).
5. Drill-in opens wrong node / loads forever / shows stopped while running (Claude iOS #81930, Cursor forum, Codex #18252).
6. Logs: forced auto-scroll, head-only truncation, ~4 MB streaming cap, search that doesn't scroll, raw ANSI codes (GitHub Actions, Vercel, Cursor).
7. Parent finishing reads as family finished (Warp states it as a known caveat).
8. Long-lived servers counted as "work to wait for" → turn parks forever (Claude #111840, T3 #17159).
9. Collapsing to counts ("Read 3 files") loses the accessible middle ground (HN 46978710).
