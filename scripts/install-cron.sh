#!/usr/bin/env bash
# Schedule Nanode's reaper on Supabase Cron, once per deployment: every
# minute POST /internal/cron/tick, hourly POST /internal/cron/sweep, both
# with CRON_SHARED_SECRET as the bearer. It is the backstop for a control
# plane that is asleep, restarting or down; the service's own timer does
# the rest while it is up. It cannot be a migration: the address and the
# secret differ per deployment and stay out of the repository. They are
# stored in Supabase Vault and the jobs read them from there
# (scripts/cron/install.sql). Safe to run again, for example after
# changing the secret.
#
# Usage: scripts/install-cron.sh [--env-file FILE]            install or update
#        scripts/install-cron.sh [--env-file FILE] --remove   remove the jobs
#                                                             and the stored values
# It takes three settings, the same as the control plane's, from its
# environment; it reads no file unless given --env-file:
#   DATABASE_URL=... PUBLIC_BASE_URL=https://... CRON_SHARED_SECRET=... scripts/install-cron.sh
#   scripts/install-cron.sh --env-file .env
# --env-file reads the file the way scripts/setup.sh reads .env (the
# comment at its top), never running it as shell, and takes these three
# from it, in place of the environment's:
#   DATABASE_URL        the Supabase database, as a role that may use cron,
#                       net and vault (the postgres role)
#   PUBLIC_BASE_URL     the control plane's public address, https (http
#                       only for this computer)
#   CRON_SHARED_SECRET  32 bytes or more (not needed with --remove)
# Needs psql 16 or newer. The secret goes to psql on its standard input,
# never on its command line, and from psql to the server as a bind
# parameter (\bind), never inside a statement's text, so it is not in
# pg_stat_activity or in the server's log of a failed statement. An older
# psql has no \bind: the script stops rather than send the secret as text.
# The database URL is passed as psql's argument, so other users of this
# computer could see it in the process list while it runs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/common.sh"
. "$ROOT/scripts/lib/dotenv.sh"
MIN_SECRET_BYTES=32

fail() { echo "install-cron: $*" >&2; exit 1; }

remove=0
env_file=""
while [ $# -gt 0 ]; do
  case "$1" in
    --remove) remove=1 ;;
    --env-file) [ $# -ge 2 ] || fail "--env-file needs a file"; env_file="$2"; shift ;;
    --env-file=*) env_file="${1#--env-file=}" ;;
    -h|--help) print_help; exit 0 ;;
    *) fail "unknown argument $1 (use --remove, --env-file FILE, or nothing)" ;;
  esac
  shift
done

if [ -n "$env_file" ]; then
  [ -f "$env_file" ] || fail "no file $env_file"
  if ! dotenv_read "$env_file"; then
    which="those lines"
    [ "$DOTENV_BAD" = 1 ] && which="that line"
    fail "fix $which of $env_file (the comment at the top of scripts/setup.sh says what a line may be). Nothing was changed."
  fi
  for i in "${!DOTENV_NAMES[@]}"; do
    case "${DOTENV_NAMES[$i]}" in
      DATABASE_URL | PUBLIC_BASE_URL | CRON_SHARED_SECRET) export "${DOTENV_NAMES[$i]}=${DOTENV_VALUES[$i]}" ;;
    esac
  done
fi

command -v psql >/dev/null || fail "psql is needed (the PostgreSQL client)"
# A psql that cannot run says why here, rather than ending the script
# without a word (set -e).
psql_version="$(psql --version 2>&1 | head -1 || true)"
psql_major="$(printf '%s' "$psql_version" | sed -n 's/^psql (PostgreSQL) \([0-9][0-9]*\).*/\1/p')"
[ -n "$psql_major" ] && [ "$psql_major" -ge 16 ] \
  || fail "psql 16 or newer is needed, to send the secret as a bind parameter (this one says: ${psql_version:-nothing}). Nothing was changed."
[ -n "${DATABASE_URL:-}" ] || fail "DATABASE_URL is not set"

# psql reads no ~/.psqlrc (-X), so nothing turns on echoing of the input.
run_psql() { psql -X -q -v ON_ERROR_STOP=1 --no-align --tuples-only "$DATABASE_URL" "$@"; }

# Every function the SQL calls, looked up by name only: their signatures
# differ between versions of the extensions.
missing="$(run_psql <<'SQL'
select string_agg(what, ', ' order by what) from (values
  ('pg_cron (cron.schedule)', 'cron', 'schedule'),
  ('pg_cron (cron.unschedule)', 'cron', 'unschedule'),
  ('pg_net (net.http_post)', 'net', 'http_post'),
  ('Supabase Vault (vault.create_secret)', 'vault', 'create_secret'),
  ('Supabase Vault (vault.update_secret)', 'vault', 'update_secret')
) as needed(what, schema_name, function_name)
where not exists (
  select 1 from pg_proc p join pg_namespace n on n.oid = p.pronamespace
   where n.nspname = schema_name and p.proname = function_name);
SQL
)" || fail "could not query the database at DATABASE_URL"
if [ -n "$missing" ]; then
  cat >&2 <<EOF
install-cron: this database does not have $missing.
Nothing was changed. On Supabase, enable the pg_cron and pg_net extensions
(Dashboard: Database, Extensions; Vault is on in every project), then run
this again. Without the schedule the control plane still runs the reaper
while it is awake, and the sweep hourly, but nothing runs either while
the service sleeps.
EOF
  exit 1
fi

if [ "$remove" = 1 ]; then
  run_psql -f "$ROOT/scripts/cron/remove.sql" >/dev/null
  echo "install-cron: removed Nanode's cron jobs and their stored values"
  exit 0
fi

[ -n "${PUBLIC_BASE_URL:-}" ] || fail "PUBLIC_BASE_URL is not set"
[ -n "${CRON_SHARED_SECRET:-}" ] || fail "CRON_SHARED_SECRET is not set (make one with: openssl rand -base64 48)"
url="${PUBLIC_BASE_URL%/}"
# The bearer goes to this address: in clear only to this computer.
case "$url" in
  https://*) ;;
  http://*)
    authority="${url#http://}"
    authority="${authority%%/*}"
    shopt -s nocasematch
    [[ "$authority" =~ ^(127\.0\.0\.1|localhost|\[::1\])(:[0-9]{1,5})?$ ]] \
      || fail "PUBLIC_BASE_URL must start with https:// (http:// only for 127.0.0.1, [::1] or localhost)"
    shopt -u nocasematch
    ;;
  *) fail "PUBLIC_BASE_URL must start with https:// (http:// only for 127.0.0.1, [::1] or localhost)" ;;
esac
# Leading and trailing spaces are not part of the value, as the control
# plane reads it.
secret="$(printf '%s' "$CRON_SHARED_SECRET" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
[ "$(printf '%s' "$secret" | wc -c)" -ge "$MIN_SECRET_BYTES" ] \
  || fail "CRON_SHARED_SECRET must be at least $MIN_SECRET_BYTES bytes, as the control plane requires"

# A psql variable in single quotes: backslashes and quotes doubled.
quote() { printf "'%s'" "$(printf '%s' "$1" | sed -e "s/\\\\/\\\\\\\\/g" -e "s/'/''/g")"; }

echo "install-cron: scheduling the reaper for $url"
run_psql <<EOF
\\set nanode_url $(quote "$url")
\\set nanode_secret $(quote "$secret")
\\i $(quote "$ROOT/scripts/cron/install.sql")
EOF
