-- Users' secrets (client-protocol.md, Secrets; data-model.md, user_secrets).
-- A row holds only AES-256-GCM ciphertext: the value and its 16-byte tag
-- (a value is 1 byte to 64 KiB), the 12-byte nonce made for the write, and
-- the version of the key that sealed it. The keys are never in the
-- database. The table has no grant to anon or authenticated (initial
-- schema); a user's rows go with the user (user_foreign_keys).

alter table public.user_secrets
  add constraint user_secrets_name_valid
    check (name ~ '^[A-Z_][A-Z0-9_]{0,63}$'),
  add constraint user_secrets_nonce_length
    check (octet_length(nonce) = 12),
  add constraint user_secrets_ciphertext_length
    check (octet_length(ciphertext) between 17 and 65552),
  add constraint user_secrets_key_version_positive
    check (key_version > 0);
