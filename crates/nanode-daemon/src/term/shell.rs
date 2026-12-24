//! Starting a terminal's shell: `/bin/bash` in a pseudo-terminal, as the
//! agent user, leading a session of its own. The `agent` terminal's shell
//! reads [`AGENT_RC`], which installs the hooks that print its marks.

use std::io::Write;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;

use command_fds::{CommandFdExt, FdMapping};

use pty_process::{OwnedReadPty, OwnedWritePty, Size};

use crate::users::Runner;

/// The shell, by a fixed path the agent cannot change.
pub const BASH: &str = "/bin/bash";

/// The descriptor on which the `agent` terminal's rc file reads the
/// terminal's value, and closes it: the value is in no process's
/// environment, where any process of the agent user could read it.
pub const TOKEN_FD: i32 = 3;

/// The `agent` terminal's rc file. It reads the terminal's value from
/// [`TOKEN_FD`] and the user's own `~/.bashrc`, then installs:
///
/// - a key binding (`C-x C-n`) through which the daemon hands the shell a
///   command: `<id> <nonce> <command as \xHH escapes>` and `0x1e` follow
///   the keys; the bound function puts the command on the line, as if
///   typed, and prints `a;<id>`; the `\r` that follows runs it. A command
///   that does not parse, or is not whole (an open quote, a missing `fi`,
///   a here-document without its end word, a last backslash), is not put
///   on the line, where bash would wait for the rest of it: the function
///   shows it and bash's complaint, and prints `a;<id>;<complaint>`;
/// - `PS0`, printed when a command starts: `s`;
/// - a first `PROMPT_COMMAND` hook: `p;<id>;<nonce>;<status>`, the id and
///   nonce empty for a command the daemon did not send. The nonce is a
///   value the daemon made for that one command;
/// - `r` at the start of `PS1`, printed once the line editor reads keys;
/// - a second key binding (`C-x C-p`), which the daemon sends when a
///   command of its own has printed no end mark and the shell waits in the
///   line editor: `u;<id>;<nonce>` when the shell has read a line since the
///   command (it is at a new prompt, not in the command's `read -e`). It
///   ends a command that replaced the shell's prompt settings, its status
///   unknown.
///
/// The bound function puts the `PROMPT_COMMAND` hooks back before each of
/// the daemon's commands if something replaced them, and the hooks put
/// `PS0` and `PS1` back. Bash holds on to `PS0` and `PS1` while the line
/// editor runs, so the bound function must not change them: when `PS0`
/// lacks its mark, it runs an empty line instead of the command, so that
/// the hooks put it back, and prints `w;<id>`, and the daemon sends the
/// command again.
/// The daemon's commands run with job control off (`set +m`), as under
/// `bash -c`: bash prints no `Done` notices into their output, and a
/// background job they start ignores SIGINT and reads no input. The hooks
/// turn it back on.
///
/// Each mark is `ESC ] 6973 ; <terminal value> ; … BEL`, which a terminal
/// does not show. `BASH_ENV` (the desktop's `DISPLAY`) is read before each
/// of the daemon's commands, since an interactive shell does not read it.
pub const AGENT_RC: &str = r#"# Nanode's agent terminal (written by nanoded).
IFS= read -r __nanode_t <&3
exec 3<&-
if [[ -r ~/.bashrc ]]; then . ~/.bashrc; fi
if [[ -z ${PS1-} || $PS1 == '\s-\v\$ ' ]]; then PS1='\w\$ '; fi
__nanode_id=
__nanode_n=
__nanode_l=0
__nanode_jc=
__nanode_r="\[\e]6973;${__nanode_t};r\a\]"
__nanode_s="\e]6973;${__nanode_t};s\a"
__nanode_hooks() {
  if [[ ${PROMPT_COMMAND@a} == *a* ]]; then
    [[ ${PROMPT_COMMAND[0]-} == __nanode_status ]] || PROMPT_COMMAND=(__nanode_status "${PROMPT_COMMAND[@]}")
    [[ ${PROMPT_COMMAND[*]: -1} == __nanode_marks ]] || PROMPT_COMMAND+=(__nanode_marks)
  else
    [[ ${PROMPT_COMMAND-} == __nanode_status$'\n'* ]] || PROMPT_COMMAND=__nanode_status$'\n'${PROMPT_COMMAND-}
    [[ $PROMPT_COMMAND == *$'\n'__nanode_marks ]] || PROMPT_COMMAND+=$'\n'__nanode_marks
  fi
} 2>/dev/null
__nanode_check() {
  local err
  if ! err=$(BASH_ENV= exec -a bash "$BASH" --norc --noprofile -O extglob -n 2>&1 <<<"$1"); then
    printf '%s' "$err"
    return 1
  fi
  if (BASH_ENV= exec -a bash "$BASH" --norc --noprofile -O extglob -n 2>/dev/null <<<"$1"$'\n;'); then
    printf '%s' "${err:-bash: unexpected end of file: the command ends with a backslash}"
    return 1
  fi
}
__nanode_job_control() {
  if [[ -n $__nanode_jc ]]; then set -m; __nanode_jc=; fi
}
__nanode_take() {
  local id n hex cmd err
  IFS=' ' read -r -d $'\x1e' id n hex || return
  __nanode_job_control
  printf -v cmd '%b' "$hex"
  if [[ -n $READLINE_LINE ]]; then history -s -- "$READLINE_LINE"; fi
  __nanode_hooks
  if [[ ${PS0-} != *"$__nanode_s" ]]; then
    READLINE_LINE=
    READLINE_POINT=0
    printf '\e]6973;%s;w;%s\a' "$__nanode_t" "$id"
    return
  fi
  __nanode_id=$id
  __nanode_n=$n
  __nanode_l=${BASH_LINENO[-1]}
  if [[ -n ${BASH_ENV-} && -r $BASH_ENV ]]; then unset DISPLAY; . "$BASH_ENV"; fi
  if err=$(__nanode_check "$cmd"); then
    READLINE_LINE=$cmd
    if [[ $- == *m* ]]; then __nanode_jc=1; set +m; fi
    printf '\e]6973;%s;a;%s\a' "$__nanode_t" "$id"
  else
    history -s -- "$cmd"
    READLINE_LINE=
    printf '%s\n' "$cmd" "$err"
    err=${err//[$'\001'-$'\037'$'\177']/ }
    printf '\e]6973;%s;a;%s;%s\a' "$__nanode_t" "$id" "$err"
  fi
  READLINE_POINT=${#READLINE_LINE}
}
__nanode_probe() {
  if [[ -n $__nanode_id ]] && (( ${BASH_LINENO[-1]} > __nanode_l )); then
    __nanode_job_control
    printf '\e]6973;%s;u;%s;%s\a' "$__nanode_t" "$__nanode_id" "$__nanode_n"
    __nanode_id= __nanode_n=
  fi
}
__nanode_status() {
  local s=$?
  __nanode_job_control
  printf '\e]6973;%s;p;%s;%s;%s\a' "$__nanode_t" "$__nanode_id" "$__nanode_n" "$s"
  __nanode_id= __nanode_n=
  return $s
}
__nanode_marks() {
  local s=$?
  [[ ${PS1-} == "$__nanode_r"* ]] || PS1=$__nanode_r${PS1-}
  [[ ${PS0-} == *"$__nanode_s" ]] || PS0+=$__nanode_s
  return $s
} 2>/dev/null
for __nanode_m in emacs vi-insert vi-command; do
  bind -m "$__nanode_m" -x '"\C-x\C-n": __nanode_take'
  bind -m "$__nanode_m" -x '"\C-x\C-p": __nanode_probe'
done
unset __nanode_m
__nanode_hooks
__nanode_marks
"#;

/// The keys that ask the `agent` shell whether it is at a new prompt.
pub const PROBE: &[u8] = b"\x18\x10";

/// The keys that hand the `agent` shell command `id`, whose end mark
/// will carry `nonce`.
pub fn payload(id: u64, nonce: &str, command: &str) -> Vec<u8> {
    let mut out = format!("\x18\x0e{id} {nonce} ").into_bytes();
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
/// instead of `~/.bashrc`, and the terminal's value on [`TOKEN_FD`]. Must
/// run on one of the runtime's worker threads,
/// not a blocking thread: the agent user's child dies with the thread that
/// started it (`setpriv --pdeathsig`).
pub fn spawn(
    runner: &Runner,
    cwd: &Path,
    env: &[(String, String)],
    rc: Option<(&Path, &str)>,
    cols: u16,
    rows: u16,
) -> anyhow::Result<Spawned> {
    let mut cmd = runner.command(BASH, cwd);
    match rc {
        Some((rc, token)) => {
            cmd.arg("--noprofile").arg("--rcfile").arg(rc).arg("-i");
            // The value waits in a pipe whose write end is closed here; the
            // read end is the shell's TOKEN_FD until the rc file closes it.
            let (read, mut write) = std::io::pipe()?;
            write.write_all(format!("{token}\n").as_bytes())?;
            drop(write);
            cmd.fd_mappings(vec![FdMapping {
                parent_fd: read.into(),
                child_fd: TOKEN_FD,
            }])?;
        }
        None => {
            cmd.arg("-i");
        }
    }
    cmd.envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let (mut pty, mut pts) = pty_process::open()?;
    // The terminal's descriptor is used after the value is put on
    // TOKEN_FD in the child: they must differ. A new descriptor takes the
    // lowest free number, which is TOKEN_FD whenever another thread has
    // just closed it; then another terminal is opened while this one
    // still holds that number, and this one is let go.
    if rc.is_some() && pts.as_fd().as_raw_fd() == TOKEN_FD {
        (pty, pts) = pty_process::open()?;
    }
    anyhow::ensure!(
        rc.is_none() || pts.as_fd().as_raw_fd() != TOKEN_FD,
        "the terminal's descriptor is {TOKEN_FD}"
    );
    pty.resize(Size::new(rows, cols))?;
    let child = pty_process::Command::from(cmd).spawn(pts)?;
    let pid = child
        .id()
        .and_then(|p| i32::try_from(p).ok())
        .ok_or_else(|| anyhow::anyhow!("the shell exited at once"))?;
    let start = crate::process::table::stat(pid).map_or(0, |p| p.start);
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
            payload(7, "n0", "a 'b'\n"),
            b"\x18\x0e7 n0 \\x61\\x20\\x27\\x62\\x27\\x0a\x1e\r".to_vec()
        );
    }
}
