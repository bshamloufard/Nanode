-- The control plane records the migrations it applied in
-- public._sqlx_migrations, which it creates itself before the first
-- migration. On Supabase every new table in public is granted to anon and
-- authenticated by default, so without this anyone holding the project's
-- public key could read, rewrite or empty that record through the Data API,
-- and a record that no longer matches the migrations stops the control
-- plane from starting. The control plane connects as the table's owner, so
-- row-level security without a policy leaves its own use as it is.

do $$
begin
  if to_regclass('public._sqlx_migrations') is not null then
    alter table public._sqlx_migrations enable row level security;
    revoke all on table public._sqlx_migrations from anon, authenticated;
  end if;
end
$$;
