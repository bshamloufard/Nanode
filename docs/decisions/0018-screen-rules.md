# 0018 Rules for the screen, decided after the phase 5 reviews

Date: 2026-12-03. Status: provisional.

Phase 5 added a desktop in each machine, browser and pixel tools for the
agent, a screen recorder, stored artifacts, and a live view the user can
take control of. Its reviews found places where the screen reached
further than intended. These are the rules chosen, each with its reason.
The contracts (`daemon-protocol.md`, `client-protocol.md`,
`harness-pi.md`, `sandbox-provider.md`, `data-model.md`) say the same. The
findings and the decision on each are in `docs/history/reports/phase-5/`.

The principles of 0016 and 0017 stand. This phase adds a third: **the
desktop is the agent's own, and the only things that reach it from
outside are a URL the owner asked for and the owner's own requests.**

1. **The desktop is the agent's.** The agent starts programs on it from
   its shell, so it can always see it and act on it. Taking control lets
   the user steer that desktop; it hides nothing from the agent and does
   not stop it. Clients must say so before a user types a secret there.
   *Why:* the review showed four ways the agent keeps the screen while
   the user "has control". Closing them means a second user and a second
   display, which changes what the feature is. That is left to the owner
   (`NEEDS_FROM_OWNER.md`).
2. **The live-view URL is the credential, all of it.** The bridge serves
   only under a random path made for each start; the provider's signed
   URL carries it. There is no rule about which page may connect. *Why:*
   a rule on the `Origin` header was beaten by a page that names itself,
   and would depend on which headers a vendor's proxy forwards.
3. **Nothing of the screen runs until it is asked for, and none of it
   outlives a pause or its daemon.** A pause ends the tools and the
   desktop before the capsule is written, and nothing starts one again
   until the machine runs again. A daemon that starts ends what an
   earlier one left. *Why:* a desktop started while a machine was being
   paused would be frozen half-started, and a killed daemon left
   browsers and recorders behind.
4. **A live view never keeps a machine awake** (0017, rule 4). The
   request counts as use once. A thread has two live views at most and a
   user six requests a minute. *Why:* each one is a call to the
   provider under the operator's key.
   *Amended 2026-12-06:* actively controlling the screen is use, as Ona
   counts keyboard and mouse input as activity. While the user holds
   control, the app sends a keepalive about once a minute
   (`POST …/desktop/keepalive`), and each moves the idle clock; the
   control plane takes it only while the user holds control of an open
   live view, six a minute at most. Passively watching is still not use
   and never keeps a machine awake. *Why:* a user driving the desktop
   for longer than the idle time would have its machine paused under
   their hands.
5. **Control goes back to the agent by itself**: when the desktop stops,
   and when the thread's last live view ends. The user can hold control
   only while a live view is open. *Why:* an agent left without its
   input tools after the user walked away could not finish its work.
6. **What is stored is a file of a known kind.** An artifact's media type
   is one of a short list no browser runs, signed into the upload and
   the download, and downloads are attachments. The daemon checks a
   recording is an MP4 before it publishes it. An upload URL never
   outlives the pending artifact it belongs to. *Why:* the recording is a
   file the agent can write, pushed to the owner's phone.
7. **A recording belongs to a run.** It needs an open run to start and is
   discarded when the run ends unless the agent stopped it. *Why:* a
   process could otherwise record outside any turn and have it published
   at the cap.
8. **Cloud metadata addresses are refused inside a machine, or the agent
   does not start.** Where the provider cannot block them, the daemon
   does, before anything of the agent runs. *Why:* the plan promises it,
   and a browser makes any web page a caller of local addresses.
9. **The provider exposes only the desktop's port.** Ports below 1024 and
   the vendor's own are refused, by the control plane before it asks and
   by the adapter. *Why:* the port number comes from inside the machine.

Not decided here, and listed as gaps in the phase 5 report: Chromium
falls back to `--no-sandbox` where its own sandbox cannot start; a
control-plane restart leaves live views to expire by themselves.
