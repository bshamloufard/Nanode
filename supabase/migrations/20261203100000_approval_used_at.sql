-- A push_default_branch approval authorises one push: the git proxy sets
-- used_at in the same statement that finds it (daemon-protocol.md, Git).
alter table public.approvals add column used_at timestamptz;
