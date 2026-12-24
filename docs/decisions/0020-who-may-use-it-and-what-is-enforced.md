# 0020 Who may use the service, and what is enforced rather than asked

Date: 2026-12-03. Status: provisional.

The final security pass (`docs/history/reports/phase-7/security-pass.md`) read
the whole system against the plan's security list. These are the rules
that came out of it. Some close a hole; some only say plainly what was
never true, so that nobody relies on it.

The principle: **a promise is either enforced by the control plane, or
it is written down as depending on the model behaving.** There is no
third kind.

## Rules

1. **Only the people the operator names may use the service.** A valid
   sign-in is not enough: `NANODE_ALLOWED_USERS` lists the emails or user
   ids that may use it, the service does not start without it, and `*`
   says in so many words "anyone who can sign in". *Why:* every user
   spends the operator's model key and sandbox account, and a Supabase
   project lets anyone sign up unless it is told not to. The operator is
   also told to turn open sign-ups and anonymous sign-ins off, and the
   number of machines has a default cap (`NANODE_MAX_SANDBOXES`, 20; at
   the cap a thread waits for a slot). An email entry trusts the sign-in
   provider's confirmation of that email; where confirmation is off, the
   operator lists user ids. (Finding H1.)

2. **What a sandbox provider runs inside the machine is out of the
   agent's reach.** The provider's adapter names the local ports of its
   own in-machine services, and the daemon's firewall refuses the agent's
   user those ports on every address, loopback included; if the rule
   cannot be added the agent is not started. *Why:* Daytona's in-machine
   toolbox runs commands as a user who may `sudo`, and by Daytona's own
   issue tracker does not check who is calling from inside. Not shown on
   a real sandbox; the rule costs nothing if it turns out to be
   unneeded. (H2.)

3. **The service checks at start that its sandboxes are what it says
   they are.** With the Daytona provider it verifies each configured
   snapshot and does not start on a container-class one. (M1.)

4. **Exactly one of the agent's actions is enforced by approval: a push
   to a repository's default branch.** The control plane sees that push
   and holds it until the user approves that exact update. Every other
   approval (`deploy`, `spend`, `other`) is the agent asking because its
   instructions tell it to; an agent that has been talked out of asking
   is not stopped. The plan's line "deploying or spending money needs
   approval in the app" is therefore true only as far as the model
   behaves, and the contracts now say so. *What follows for a user:*
   - a branch the agent pushes runs the repository's own CI, with
     whatever secrets and token rights that repository gives its
     workflows: protect the default branch and give workflows a
     read-only token by default;
   - the agent holds every secret its user stored and can reach the
     internet: do not store production credentials as secrets.
   Enforcing more needs either an egress policy per thread or secrets
   scoped per repository; both are open (decision 0019, "Not decided
   here"). (M2, M3.)

5. **A push the control plane accepts is recorded by the control
   plane**, as an event the agent cannot write or prevent: repository,
   ref, the two commits, and whether an approval was used. The rest of a
   thread's event log is the agent's machine's account of itself. (L1.)

6. **An approval the control plane cannot check is shown as the agent's
   claim.** Only a default-branch push has details the control plane
   verifies against what is pushed. A client labels every other
   approval's text as coming from the agent. (L5.)

7. **Deleting an account removes access first and identity last.**
   Secrets, the GitHub link and devices go in the request itself; then
   threads, machines before objects; then any object still under the
   user's name; then the sign-in user. The route needs a token issued in
   the last five minutes, and a token issued before the deletion
   finished stays refused. Deleting a user in the sign-in provider's own
   dashboard is made to take the same path. (M4, L6, and the design
   review.)

8. **The hourly sweep runs without anyone's help.** The service's own
   timer runs it; the cron routes start the work and answer at once; the
   cron secret is at least 32 bytes. *Why:* the sweep is what finds
   orphaned machines and objects, and it ran only if an operator had
   scheduled a call that was then cut off after 30 seconds. (M4, L3.)

9. **Tokens given to a machine live 15 minutes, not an hour.** They are
   renewed over the daemon's connection well before that. (L2.)

10. **A secret's value can be in more places than rule 12 of decision
    0019 listed**, and that rule is corrected: any file the agent writes
    (and so the thread's capsule in object storage), any commit it
    pushes, and anywhere on the internet it sends it. (L4.)

## Not done, and recorded as open

- Pinning CI actions and base images by digest, a checksum for the
  scanner CI downloads, and `cargo audit` / `npm audit` jobs (L7).
- A warning, when a repository is linked, that its workflows can write
  or that its default branch is unprotected (part of M2).
- Running the redactor over workspace files when a capsule is written
  (part of L4).
- A test that runs queries as the `authenticated` role to prove the
  row-level policies, if the fix round does not get to it.
