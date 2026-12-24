# Reads a file of settings as data, never as shell. Read with `.`, never run.
# What a line may be is in the comment at the top of scripts/setup.sh.

# dotenv_read <file>: reads <file> as that comment says, into
# DOTENV_NAMES and DOTENV_VALUES. Fails when a line is not NAME=value,
# naming each such line by its number and the kind of thing wrong with it,
# never by its content; DOTENV_BAD is how many there are.
dotenv_read() {
  local line n=0 name value why
  local re_line='^([A-Za-z_][A-Za-z0-9_]*)=(.*)$'
  local re_double='^"([^"]*)"$'
  local re_single="^'([^']*)'\$"
  local re_quote="[\"']"
  local re_quote_first="^[\"']"
  local re_space_first='^[[:space:]]'
  local re_space_last='[[:space:]]$'
  local re_export='^export[[:space:]]'
  local re_space_or_hash='[[:space:]#]'
  DOTENV_NAMES=()
  DOTENV_VALUES=()
  DOTENV_BAD=0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    line="${line%$'\r'}"
    [[ "$line" =~ ^[[:space:]]*(#.*)?$ ]] && continue
    why=""
    if ! [[ "$line" =~ $re_line ]]; then
      if [[ "$line" != *=* ]]; then
        why="no = in it"
      elif [[ "$line" =~ $re_export ]]; then
        why="export before the name"
      elif [[ "$line" =~ $re_space_first ]]; then
        why="space before the name"
      elif [[ "${line%%=*}" =~ $re_space_last ]]; then
        why="space around the ="
      else
        why="the name is not letters, digits and _, not starting with a digit"
      fi
    else
      name="${BASH_REMATCH[1]}"
      value="${BASH_REMATCH[2]}"
      if [[ "$value" =~ $re_double ]] || [[ "$value" =~ $re_single ]]; then
        value="${BASH_REMATCH[1]}"
      elif [[ "$value" =~ $re_space_first ]]; then
        why="space around the ="
      elif [[ "$value" =~ $re_quote_first ]]; then
        why="unbalanced quotes"
      elif [[ "$value" =~ $re_space_or_hash ]]; then
        why="a space, tab or # in a value without quotes"
      elif [[ "$value" =~ $re_quote ]]; then
        why="a quote inside a value without quotes"
      fi
    fi
    if [ -n "$why" ]; then
      echo "line $n of $1: $why" >&2
      DOTENV_BAD=$((DOTENV_BAD + 1))
      continue
    fi
    DOTENV_NAMES+=("$name")
    DOTENV_VALUES+=("$value")
  done <"$1"
  [ "$DOTENV_BAD" = 0 ]
}

# Exports what dotenv_read read.
dotenv_export() {
  local i
  for i in "${!DOTENV_NAMES[@]}"; do
    export "${DOTENV_NAMES[$i]}=${DOTENV_VALUES[$i]}"
  done
}
