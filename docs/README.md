# The documents

Law is what the code must agree with: change it first, or with the code.
A guide helps you do something and is mended when it is wrong. History is
what happened: nobody mends it, and where it disagrees with the code or
the law, it is history that is old.

## Law

- [contracts/](contracts/README.md): the protocols and data models between
  the parts. They win over every other page. (Where a wire type in
  `crates/nanode-proto` and its contract differ, the tested type wins and
  the contract is mended.)
- [decisions/](decisions/README.md): what was chosen and why, numbered. A
  decision is never rewritten, only superseded by a later one.
- [design-language.md](design-language.md): how code, commits and screens
  are written here. [engineering.md](engineering.md): how work is done:
  tests, secrets, reports.
- [security.md](security.md): what Nanode protects and what it does not.
- [ios/](ios/): the app. [client.md](ios/client.md) (what it owes the
  backend), [colour.md](ios/colour.md), [motion.md](ios/motion.md),
  [one-line.md](ios/one-line.md) (its look),
  [background-work.md](ios/background-work.md).

## Guides

- [getting-started.md](getting-started.md): run it on your computer.
- [deploy.md](deploy.md): run it with your own accounts.
- [architecture.md](architecture.md): how the parts fit together.
- [research/](research/): what vendors' services were found to do, dated.
  Check a fact against the vendor before you build on it.
- [brand/](brand/): the mark and the script that draws it.
- [demo/](demo/script.md): the demo video, its script and what is real in it.

## History

- [history/](history/README.md): the plan, the specs of finished work, and
  its reports and reviews.

`scripts/check-links.py` fails when a link, or a path a comment names,
leads nowhere.
