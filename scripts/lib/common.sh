# What more than one script needs. Read with `.` from the repository's root
# (`. scripts/lib/common.sh`), never run. Works in bash 3.2, which a Mac has.

# Prints the comment at the top of the running script: its --help.
print_help() {
  awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" | sed 's/^# \{0,1\}//'
}

# free_port <first> <last>: prints the first port in the range on which
# nothing on this computer answers HTTP; nothing when there is none.
free_port() {
  local port
  for port in $(seq "$1" "$2"); do
    curl -s -o /dev/null --max-time 1 "http://127.0.0.1:$port/" || { echo "$port"; return; }
  done
}

# Removes terminal escape sequences and carriage returns from its input.
# Needs GNU sed.
strip_escapes() {
  sed -E 's/\x1b\][^\x07]*\x07//g; s/\x1b\[[0-9;?]*[ -\/]*[@-~]//g; s/\x1b[()][0-9A-Za-z]//g; s/\x1b[=>]//g; s/\r//g'
}

# group_alive <process group>: whether any process of it is left.
group_alive() { kill -0 -- "-$1" 2>/dev/null; }

# interrupt_group <process group>: sends it SIGINT, as Ctrl-C would, and
# waits up to 60 s for it to end. Fails when something of it is left.
interrupt_group() {
  kill -INT -- "-$1" 2>/dev/null || true
  local _
  for _ in $(seq 1 60); do group_alive "$1" || return 0; sleep 1; done
  ! group_alive "$1"
}
