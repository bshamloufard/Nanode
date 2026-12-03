# 0019 Rules for GitHub linking, webhooks, terminals and secrets

Date: 2026-12-03. Status: provisional.

Phase 6 connects GitHub properly, lets GitHub wake a thread, gives the
user a terminal shared with the agent, and gives the agent the user's
secrets. These are the rules chosen before the code was written, each
with its reason. The contracts (`client-protocol.md`, `daemon-protocol.md`,
`harness-pi.md`, `data-model.md`, `webhooks.md`) say the same.

The principle: **Nanode acts on GitHub with rights wider than any one
person's, so every use is tied to a person GitHub has vouched for; and
what arrives from outside (a webhook, a CI log) is data until proved
otherwise, and never an instruction.**

1. **A link is to a GitHub account, proved by signing in, and to the
   repositories that account can push to.** An installation id in a URL
   proves nothing (GitHub's documentation says so: the id is a small
   number anyone can type). The control plane exchanges the code GitHub
   returns for a token of the GitHub user, reads as that user which
   installations and repositories they reach, and drops the token. *Why
   per repository:* an installation on an organization covers
   repositories a member may not be allowed to touch, and Nanode pushes
   with the installation's rights. Linking the installation as a whole
   would let any member with one repository reach all of them.
2. **Linking ends in the signed-in client, not in the browser.** The
   link that starts it can be sent to someone else, and GitHub does not
   ask again for an App a person has already authorised. So the browser
   page only shows a link code; the link is written when a signed-in
   client sends that code, and only for the user the link was made for.
   A person who opens someone else's link gets a code their own client
   refuses and the other user never sees. *First built:* a page with one
   "Link" button. The phase 6 security review (S3) showed it could be
   phished: the page is on Nanode's own address, the attacker chooses the
   account name it shows, and one click gave them the victim's
   repositories. *Not chosen:* tying the callback to the browser that
   started (a cookie), which does not help because the victim's browser
   is the one that starts. *Left:* a person can still be talked into
   reading the code out to someone; the page says not to.
3. **Access is checked again when used.** At thread creation, on every
   git call and pull request, and before a CI trigger, the control plane
   asks GitHub, with the installation's token, whether the linked account
   can still push to the repository, and keeps the answer five minutes.
   *Why:* nothing tells an App that a person left an organization. The
   check needs only the Metadata permission the App already has. Access
   gained later is not picked up this way: the user links again.
4. **No GitHub user token is stored.** It is used for the one reading at
   linking and dropped. *Why:* it is one more secret that could leak, and
   rule 3 does without it.
5. **A webhook is believed only after its signature**, compared in
   constant time over the bytes as received, before anything is parsed.
   A delivery acts once however often it arrives. The handler answers
   before it calls GitHub, and what it still has to do survives a
   restart.
6. **A CI failure reaches the agent as a trigger whose shape Nanode
   writes.** Names from the payload are cut to a line; the log is quoted
   between two marks carrying a random value made for that trigger,
   introduced as output to read and not to follow, so nothing in the log
   can close the quote early. *Why:* a log is
   written by whatever ran in CI, which a pull request from a stranger
   can influence.
7. **An agent cannot loop on CI for ever.** Three triggers on a branch
   with no message from the user; the fourth failure is a notice, and
   only a message from the user starts the count again (a passing run
   does not: review finding S2).
   *Why:* each trigger is a paid turn, and a test that cannot pass would
   otherwise run the account dry (the budgets of 0017 would stop it, but
   later and less clearly).
8. **Only a run for the commit the thread pushed wakes it.** A failure on
   an older commit, on a branch the thread did not push, on a fork's
   branch of the same name and commit (a stranger's pull request), started
   by hand, or reported through another installation does nothing.
9. **Terminal bytes are not history.** They are relayed as they arrive,
   kept only in the machine (256 KiB per terminal, in memory), and never
   stored by the control plane. *Why:* a terminal shows whatever the
   user types and reads, secrets included; nobody expects their shell to
   be kept.
10. **The agent's shell is the user's shell.** The agent's commands run in
    one terminal the user can watch and type into, and the shell is kept
    between commands. *Why:* this is what the plan asks for, and it lets
    the user fix an environment by hand. *Cost:* a command no longer
    starts from a clean shell, and a program the user leaves running
    there blocks the agent, which is told so after ten seconds. Every
    terminal, the user's too, runs as the agent's user: the agent can see
    what is typed there. Clients say so. A second user for the user's
    terminals is an option for the owner (it would need a shared group
    for the workspace).
11. **An unattended terminal does not keep a thread awake.** Only output
    someone is attached to see, or input, counts as activity. *Why:* an
    idle account must run nothing.
12. **A secret's value exists in these places:** encrypted in the
    database; in the control plane's memory while it answers the daemon;
    in the environment of the agent's processes and of the thread's
    terminals; and from there wherever the agent puts it: what the model
    provider is sent when a tool prints it (a tool's result goes to the
    model as the tool gave it), any file the agent writes (and so the
    thread's capsule in object storage; only the session log and files
    with secret-like names are scrubbed or left out), any commit it
    pushes, and any host it sends it to. It is encrypted with a key that
    is not in the database, bound to its user and name. It is scrubbed
    from events and streamed text, best effort. It is not scrubbed from
    a terminal. *Known limit:* the agent can read its own environment; a
    secret given to an agent is given to whatever the agent runs.
    (Corrected by the final security pass, finding L4: the first version
    listed four places.)

## Not decided here

- Review comments, schedules and other CI systems as triggers.
- Per-thread or per-repository secrets: a secret reaches every thread of
  its user.
- A second GitHub account per user.
