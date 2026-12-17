-- The Live Activity a phone shows (`PUT /v1/devices/{device_id}/activity`;
-- client-protocol.md, Live Activities; decision 0036): at most one per
-- device. Not part of `devices`: a phone may show one without allowing
-- notifications, and has then no row there.
--
-- `key` is the AES-256 key the phone made for its news. It is sealed as a
-- secret is (20261207000000_secrets.sql): the ciphertext with its tag, the
-- nonce made for the write, and the version of the key that sealed it.
--
-- Not granted to anon or authenticated; a user's rows go with the user.
create table public.live_activities (
  user_id uuid not null references auth.users (id) on delete cascade,
  device_id uuid not null,
  -- The activity's own push token. It belongs to one device.
  token text not null unique,
  key_nonce bytea not null check (octet_length(key_nonce) = 12),
  key_ciphertext bytea not null check (octet_length(key_ciphertext) between 17 and 256),
  key_version integer not null check (key_version > 0),
  environment text not null check (environment in ('sandbox', 'production')),
  bundle_id text not null,
  -- When the phone put it up. iOS ends one after eight hours.
  started_at timestamptz not null,
  -- The updates sent to it.
  updates bigint not null default 0,
  updated_at timestamptz not null default now(),
  primary key (user_id, device_id)
);

alter table public.live_activities enable row level security;
revoke all on table public.live_activities from anon, authenticated;
