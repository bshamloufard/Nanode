# 0001 Build the backend only, in a cloud container

Date: 2026-12-03. Status: decided by the owner.

The owner asked for everything that does not need a Mac, Xcode or an iPhone.
Phase 2 (the iOS app) and the app screens of phases 5 and 6 are skipped. The
`nanode` command-line client stands in for the phone and speaks exactly the
client protocol the app will. The build ends with a handoff document for the
iOS track.

The plan says agents work on the owner's MacBook. They do not: the build
runs in a cloud container, so there is no simulator and no Xcode.

API keys arrive at the end. Until then every external service has a fake,
and a test that has only passed against fakes says so.

One branch and one pull request per phase, merged by the orchestrator when
the phase's exit test passes.
