# Reading a thread

A reader should be able to find their request, see what is happening, and read the answer in a single pass. Someone debugging the same turn needs the command, the output and the agent that ran it. Keep those details close to the line they explain.

## What informed the design

- [OpenAI’s App Server](https://openai.com/index/unlocking-the-codex-harness/) separates individual events from the turn they belong to. On the phone, a new request deserves more space than another event in the same turn.
- [Anthropic’s research system](https://www.anthropic.com/research/multi-agent-research-system) delegates distinct questions and synthesizes the answers. [Cognition’s managed sessions](https://cognition.ai/blog/devin-can-now-manage-devins) let a reader inspect each worker independently. Show each assignment once, in launch order, with its own destination.
- In the iOS references on Mobbin, [ChatGPT](https://mobbin.com/screens/fee76439-e4ce-4ff1-88fb-5f50a6bdf114?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) puts tool activity in quieter lines between paragraphs. [Claude](https://mobbin.com/screens/9f5702c8-bcad-4b9e-a02b-50baa90a3bc3?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) separates reading, response actions and the composer through type and space. In Nanode, prose gets the full column and activity has a shared inset.
- [Linear’s redesign](https://linear.app/now/how-we-redesigned-the-linear-ui) aligned small controls across surfaces. [Marek Minor’s icon study](https://www.minoradventures.co/blog/the-making-of-cursors-icons) shows how crowded junctions change apparent weight. Judge a glyph beside its neighbors at phone size.
- [Karri Saarinen on Airbnb’s design system](https://karrisaarinen.com/posts/building-airbnb-design-system) describes how the same primitives can still produce inconsistent combinations. [Uber Engineering](https://www.uber.com/blog/design-system-at-scale/) tracks component reuse and accessibility. Share the layout and behavior of a whole row and test it through its accessibility labels.
- [Emil Kowalski on frequency](https://emilkowal.ski/ui/you-dont-need-animations) gives a useful test for motion. A change in the current task deserves attention. A clock ticking every second should leave the layout still.

## Reading a real run

[Luke Wroblewski’s experiments with agent activity](https://www.lukew.com/ff/2142/showing-the-work-of-agents-in-ui) show how much a finished response changes when its operations recede. [Craig Mod on reading](https://craigmod.com/essays/a_simpler_page/) and [Rauno Freiberg on grids](https://rauno.me/craft/vercel) informed the consistent left edge. The [ChatGPT coding thread](https://mobbin.com/screens/23bc4e77-ed7e-48a9-9337-f8b8dba59ddf?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) keeps command counts beside prose. [Perplexity](https://mobbin.com/screens/70c2d0ff-7e27-41db-9f2a-1dcdd3a4b43b?utm_source=chatgpt&utm_medium=ai-assistant&utm_source_platform=mcp) indents related events.

The reading order is request, activity, answer. Show a single folded row with an outline history mark, the number of calls, any exceptions and the turn totals. Opening it reveals categories. Repeated browser visits belong together even when the agent sends several updates between visits. An unsuccessful attempt counts as a failed step. It does not determine the outcome of the turn.

Group calls by the channel carried on the event. Keep their original numbers across categories so readers can place a progress update in context. Progress keeps the agent’s words and thoughts in order. In a long category, preview the first and last two calls plus any failures, interruptions, running calls or open details. Keep the entire list one tap away. A single category without progress skips the category index.

## Extending the thread

| Question | Use | Behavior |
| --- | --- | --- |
| What did I ask? | `UserBubble` | Right aligned, with queued or cancelled delivery shown below. |
| What did the agent say? | `AgentTextRow` | Full-width Markdown. Keep the answer outside the activity group. |
| What led to it? | `WorkHeading` | A 16 pt outline symbol on a 20 pt axis, an 8 pt gap and a trailing chevron. The heading keeps exceptions visible when folded. |
| What can I read in detail? | `WorkGroup` | A 44 pt disclosure for a thought or assignment. |
| How is each item doing? | `WorkRow` | An assignment uses the same 20 pt axis. Its status mark connects to its siblings. A step uses its original number in that column. |
| What can I review or open? | Approval, artifact, changes or child thread card | Keep decisions, files and independent threads as discrete destinations. |
| Where is the turn now? | `ActivityRow` or `TurnEndRow` | Align the live and final status with the work above. |

The spacing between entries belongs to `TimelineList`. Related controls already contain their own tap area. Keep consecutive controls together and give the next request the longest pause.

`ThreadLine.compose` groups calls, thoughts and intervening messages for display. The last message stays in the thread. User messages, approvals, notices, subagents, artifacts, tasks and other independent events separate runs. A failed or stopped turn stays visible. Repeated consecutive pause or shutdown events show just the latest state.

All disclosures start closed. Only the reader opens one. Step IDs preserve open command details across a fold. Reserve animated status marks for live activity and the existing machine status.

`MarkdownLayout` gives headings, paragraphs, lists and fenced code their own spacing. A list where every bullet starts with a filename in backticks gets an outline document symbol per row. These are textual references. Only artifacts provide access to actual files.

Use `Motion.disclose` for changes in place. Keep status movement local to the mark or the latest call. With Reduce Motion enabled the disclosure changes immediately. Follow the [color](ios-colour.md) and [motion](ios-motion.md) rules for new states.

## Check a change

Run the Debug app with `-demoScene` and one of the names below. Check the largest supported text size as well as the default.

- `activity-history` covers a long turn, a failed browser check, interleaved updates and four machine pauses before shutdown. Open Browser, inspect the failure, show all steps and read Progress.
- `agents` and `agents-done` cover a long assignment, parallel calls, a fork and mixed outcomes. Open the group and inspect a result.
- `agent-sheet` shows how call history fits beside the clock. Open the assignment and a failed command.
- `node22` loads earlier messages and has both steered and queued input. Open a command and follow it to the terminal.
- `waiting`, `task-failed` and `child` cover the task dock, individual task outcomes and thread navigation.
- `decision` and `done` cover approval and delivery. Verify that the last line clears the composer.
