//! Starting a terminal's shell: `/bin/bash` in a pseudo-terminal, as the
//! agent user, leading a session of its own. The `agent` terminal's shell
//! reads [`AGENT_RC`], which installs the hooks that print its marks.

use std::path::Path;

use pty_process::{OwnedReadPty, OwnedWritePty, Size};

use crate::users::Runner;

/// The shell, by a fixed path the agent cannot change.
pub const BASH: &str = "/bin/bash";

/// The variable that carries the `agent` terminal's token to its rc file,
/// which unsets it.
pub const TOKEN_VAR: &str = "NANODE_TERM_TOKEN";

/// The `agent` terminal's rc file. It reads the user's own `~/.bashrc`,
/// then installs:
///
/// - a key binding (`C-x C-n`) through which the daemon hands the shell a
///   command: `<id> <command as \xHH escapes>` and `0x1e` follow the keys,
///   the bound function puts the command on the line, as if typed, and
///   prints `a;<id>` (with bash's complaint when the command does not
///   parse); the `\r` that follows runs it;
/// - `PS0`, printed when a command starts: `s`;
/// - a first `PROMPT_COMMAND` hook: `p;<id>;<status>`, the id empty for a
///   command the daemon did not send;
/// - `r` at the start of `PS1`, printed once the line editor reads keys.
///
/// Each mark is `ESC ] 6973 ; <token> ; … BEL`, which a terminal does not
/// show. `BASH_ENV` (the desktop's `DISPLAY`) is read before each of the
/// daemon's commands, since an interactive shell does not read it.
pub const AGENT_RC: &str = r#"# Nanode's agent terminal (written by nanoded).
__nanode_t=$NANODE_TERM_TOKEN
unset NANODE_TERM_TOKEN
if [[ -r ~/.bashrc ]]; then . ~/.bashrc; fi
if [[ -z ${PS1-} || $PS1 == '\s-\v\$ ' ]]; then PS1='\w\$ '; fi
__nanode_id=
__nanode_r="\[\e]6973;${__nanode_t};r\a\]"
__nanode_s="\e]6973;${__nanode_t};s\a"
__nanode_take() {
  local id hex cmd err
  IFS=' ' read -r -d $'\x1e' id hex || return
  printf -v cmd '%b' "$hex"
  if [[ -n $READLINE_LINE ]]; then history -s -- "$READLINE_LINE"; fi
  READLINE_LINE=$cmd
  READLINE_POINT=${#READLINE_LINE}
  __nanode_id=$id
  if [[ -n ${BASH_ENV-} && -r $BASH_ENV ]]; then unset DISPLAY; . "$BASH_ENV"; fi
  if err=$(BASH_ENV= "$BASH" --norc --noprofile -O extglob -n -c "$cmd" 2>&1); then
    printf '\e]6973;%s;a;%s\a' "$__nanode_t" "$id"
  else
    err=${err//[$'\001'-$'\037'$'\177']/ }
    printf '\e]6973;%s;a;%s;%s\a' "$__nanode_t" "$id" "$err"
  fi
}
__nanode_status() {
  local s=$?
  printf '\e]6973;%s;p;%s;%s\a' "$__nanode_t" "$__nanode_id" "$s"
  __nanode_id=
  return $s
}
__nanode_marks() {
  local s=$?
  [[ $PS1 == "$__nanode_r"* ]] || PS1=$__nanode_r$PS1
  [[ $PS0 == *"$__nanode_s" ]] || PS0+=$__nanode_s
  return $s
}
for __nanode_m in emacs vi-insert vi-command; do
  bind -m "$__nanode_m" -x '"\C-x\C-n": __nanode_take'
done
unset __nanode_m
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a'* ]]; then
  PROMPT_COMMAND=(__nanode_status "${PROMPT_COMMAND[@]}" __nanode_marks)
else
  PROMPT_COMMAND=$'__nanode_status\n'"${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}__nanode_marks"
fi
"#;

/// The keys that hand the `agent` shell command `id`.
pub fn payload(id: u64, command: &str) -> Vec<u8> {
    let mut out = format!("\x18\x0e{id} ").into_bytes();
    for b in command.bytes() {
        out.extend_from_slice(format!("\\x{b:02x}").as_bytes());
    }
    out.extend_from_slice(b"\x1e\r");
    out
}

/// A shell that runs.
pub struct Spawned {
    pub child: tokio::process::Child,
    pub reader: OwnedReadPty,
    pub writer: OwnedWritePty,
    /// The shell's pid, which is also its session's id.
    pub pid: i32,
    /// Its start time, for the record.
    pub start: u64,
}

/// Starts `/bin/bash` in a new pseudo-terminal of `cols` by `rows`, as the
/// agent user in `cwd` with exactly `env`. With `rc`, bash reads that file
/// instead of `~/.bashrc`. Must run on one of the runtime's worker threads,
/// not a blocking thread: the agent user's child dies with the thread that
/// started it (`setpriv --pdeathsig`).
pub fn spawn(
    runner: &Runner,
    cwd: &Path,
    env: &[(String, String)],
    rc: Option<&Path>,
    cols: u16,
    rows: u16,
) -> anyhow::Result<Spawned> {
    let mut cmd = runner.command(BASH, cwd);
    match rc {
        Some(rc) => {
            cmd.arg("--noprofile").arg("--rcfile").arg(rc).arg("-i");
        }
        None => {
            cmd.arg("-i");
        }
    }
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let (pty, pts) = pty_process::open()?;
    pty.resize(Size::new(rows, cols))?;
    let child = pty_process::Command::from(cmd).spawn(pts)?;
    let pid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .ok_or_else(|| anyhow::anyhow!("the shell exited at once"))?;
    let start = super::procs::stat(pid).map_or(0, |p| p.start);
    let (reader, writer) = pty.into_split();
    Ok(Spawned {
        child,
        reader,
        writer,
        pid,
        start,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_carries_every_byte_as_an_escape() {
        assert_eq!(
            payload(7, "a 'b'\n"),
            b"\x18\x0e7 \\x61\\x20\\x27\\x62\\x27\\x0a\x1e\r".to_vec()
        );
    }
}
