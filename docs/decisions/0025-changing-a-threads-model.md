# 0025 A thread's model and effort can change, from its next turn

Date: 2026-12-07. Status: provisional.

Until now a thread's model and effort were fixed when it was created. The
owner asked to change them from a thread's composer, as Claude's apps let
you change the model between messages.

**What was decided.**

1. `PATCH /v1/threads/{id}` takes `model` and `effort`, checked as at
   creation (a model `GET /v1/models` lists; an effort that model takes).
   The `Thread` shows the new values at once.
2. A change takes effect when the thread is next idle: no turn open and no
   input owed one. A turn never changes model or effort part way; a
   message queued or steered into a running turn runs in it.
3. The change waits in `threads.next_model` and `next_effort`. A database
   trigger moves them into `model` and `effort` on the first write of the
   row that finds the thread idle. One rule in one place, rather than a
   check in each of the paths that can end a turn or settle an input
   (daemon events, the daemon's mark, the control plane closing a turn,
   the reaper).
4. The model proxy still allows exactly one model per thread, `model`,
   read at each call. Because `model` changes only while no call can be
   under way, the proxy needs no window in which two models are allowed,
   and never allows one the server's list does not have.
5. The daemon is told with a new `config` message, sent just before the
   first input after the change, on the connection that carries the
   inputs. Sending it there, not when the change happens, keeps it in
   order with the inputs without a second channel to order against.
6. Pi reads its models once, at start, and resumes a session on the
   session's last model. So the daemon restarts Pi while it is idle, with
   `models.json` naming only the new model and `--model` naming it, on
   the same session. A restart costs about half a second and happens only
   at a change.

**Considered and not done.**

- Stamping each input with a model and letting the daemon choose per run:
  the proxy would have to allow every model some live input named, and
  would no longer know the one model a thread may call.
- Allowing the old and the new model for a while after a change: widens
  what a thread may call, and the window would be a guess.
- Pi's `set_model` without a restart: Pi only switches to a model it
  loaded at start, and loading every allowed model into each sandbox
  would let the agent pick one the proxy then refuses.
- Refusing the change while a turn runs (409 `turn_open`, as pause does):
  the user picks the model while writing, often while the agent works.
