// The agent's `bash` (docs/contracts/harness-pi.md, The shared shell).

import {
  type BashOperations,
  createBashToolDefinition,
  createLocalBashOperations,
  DEFAULT_MAX_BYTES,
  DEFAULT_MAX_LINES,
  type ExtensionAPI,
} from "@earendil-works/pi-coding-agent";

import { CHILD, FRESH_CHILD } from "./child";
import { request } from "./socket";

// The longest timeout Pi's own shell takes (a timer's limit), in ms.
const MAX_TIMEOUT_MS = 2_147_483_647;

// Why Pi's own shell would refuse `timeout`, in its words; undefined when it
// takes it.
function invalidTimeout(timeout: number | undefined): string | undefined {
  if (timeout === undefined) {
    return undefined;
  }
  if (!Number.isFinite(timeout) || timeout <= 0) {
    return "Invalid timeout: must be a finite number of seconds";
  }
  if (timeout * 1000 > MAX_TIMEOUT_MS) {
    return `Invalid timeout: maximum is ${MAX_TIMEOUT_MS / 1000} seconds`;
  }
  return undefined;
}

// Pi's `bash` with its command run by the daemon in the `agent` terminal:
// `bash.run` answers with `{"delta"}` lines as output arrives, then the
// result. Pi itself cuts long output, reports the exit status and words a
// timeout or an abort, as for its own shell.
const terminalBash: BashOperations = {
  exec: async (command, _cwd, { onData, signal, timeout }) => {
    const invalid = invalidTimeout(timeout);
    if (invalid !== undefined && !signal?.aborted) {
      throw new Error(invalid);
    }
    const onDelta = (text: string) => onData(Buffer.from(text, "utf8"));
    const params = timeout === undefined ? { command } : { command, timeout_secs: timeout };
    const result = await request("bash.run", params, { signal, onDelta });
    if (result.state_lost === true) {
      onDelta("\n[The shell was started again: earlier cd, export and other shell state are gone.]\n");
    }
    if (result.timed_out === true) {
      throw new Error(`timeout:${String(timeout)}`);
    }
    return { exitCode: typeof result.exit_code === "number" ? result.exit_code : null };
  },
};

// The main agent's `bash`, which a fork keeps too.
const MAIN_BASH =
  "Execute a bash command in your shell. The shell is kept between commands: a cd or an export lasts " +
  "into the next command, and the first command starts in the repository. The user may be watching " +
  "this shell and typing into it. Returns the output (stdout and stderr together, as a terminal shows " +
  `them) and the exit status. Output is truncated to last ${DEFAULT_MAX_LINES} lines or ` +
  `${DEFAULT_MAX_BYTES / 1024}KB (whichever is hit first). If truncated, full output is saved to a temp ` +
  "file. Optionally provide a timeout in seconds. A command that asks for input waits for the user to " +
  "type it, or for the timeout: avoid ones that wait for input (editors, pagers, prompts). Background " +
  "jobs a command starts, those of a command that timed out among them, keep running in the shell " +
  "until they end or are killed.";

// A fresh subagent's `bash`: Pi's own, a new shell for each command, with
// no input.
const FRESH_CHILD_BASH =
  "Execute a bash command. Each command runs in a new shell that starts in the repository: a cd or an " +
  "export does not last into the next command, so chain commands with && when one needs another's. A " +
  "command gets no input: avoid ones that wait for it (editors, pagers, prompts). Returns the output " +
  `(stdout and stderr) and the exit status. Output is truncated to last ${DEFAULT_MAX_LINES} lines or ` +
  `${DEFAULT_MAX_BYTES / 1024}KB (whichever is hit first). If truncated, full output is saved to a temp ` +
  "file. Optionally provide a timeout in seconds.";

export function registerBash(pi: ExtensionAPI) {
  // A subagent's commands run each in a private shell of their own (Pi's
  // own), not in the shared `agent` terminal: that shell is the user's to
  // see and one command at a time. A fork's tool keeps the main agent's
  // name, description and schema, so that its tool list is the main
  // agent's; a fresh subagent's says what its shell does.
  const bash = createBashToolDefinition(process.cwd(), {
    operations: CHILD ? createLocalBashOperations() : terminalBash,
    exposeSessionEnvironment: false,
  });
  pi.registerTool({ ...bash, description: FRESH_CHILD ? FRESH_CHILD_BASH : MAIN_BASH });
}
