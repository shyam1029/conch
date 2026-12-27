# Conch shell integration for bash: marks for the terminal, OSC 133 (A prompt, B input, C
# command, D exit status) and OSC 7 (folder).
#
# For bash 4+, Conch starts `bash --posix` with ENV naming this file, and the file then does
# what a login shell does. macOS's /bin/bash (3.2) can't be started that way: there, source
# this file at the end of ~/.bash_profile (see Conch's README). Keep the syntax 3.2's.

# While this file is loading the user's startup files, a `source` of it from one of them does
# nothing: the outer run installs the marks, after all of them.
if [ -n "${__conch_loading-}" ]; then
  return 0
fi

if [ -n "${CONCH_BASH_LOGIN-}" ]; then
  __conch_loading=1
  set +o posix
  # POSIX mode turned this on, and leaving the mode doesn't turn it off.
  shopt -u inherit_errexit 2>/dev/null
  unset CONCH_BASH_LOGIN
  if [ -n "${CONCH_BASH_ENV+set}" ]; then
    export ENV="$CONCH_BASH_ENV"
    unset CONCH_BASH_ENV
  else
    unset ENV
  fi
  # Started in POSIX mode, bash chose ~/.sh_history.
  if [ "${HISTFILE-}" = "$HOME/.sh_history" ]; then
    HISTFILE="$HOME/.bash_history"
  fi
  # What a login shell reads. A few differences remain: `shopt -q login_shell` is false, $0 is
  # `bash` rather than `-bash`, and ~/.bash_logout isn't run.
  [ -r /etc/profile ] && . /etc/profile
  for __conch_file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
    if [ -r "$__conch_file" ]; then
      . "$__conch_file"
      break
    fi
  done
  unset __conch_file __conch_loading
fi

# Interactive shells only, and only once (the variable is not exported).
case $- in
  *i*) ;;
  *) return 0 ;;
esac
if [ -n "${CONCH_SHELL_INTEGRATION_LOADED-}" ]; then
  return 0
fi
CONCH_SHELL_INTEGRATION_LOADED=1
__conch_ran=
__conch_history=

# Percent-encodes $1 byte by byte into REPLY.
__conch_encode() {
  local LC_ALL=C
  local i c hex
  REPLY=
  for ((i = 0; i < ${#1}; i++)); do
    c=${1:i:1}
    case $c in
      [A-Za-z0-9._~/-]) REPLY+=$c ;;
      *)
        # bash 3.2 gives bytes above 127 as negative numbers.
        printf -v hex '%d' "'$c"
        printf -v hex '%%%02X' $((hex & 255))
        REPLY+=$hex
        ;;
    esac
  done
}

# The last history entry, as "<number><flag> <line>".
__conch_last_history() {
  HISTTIMEFORMAT= builtin history 1
}

# Sends C, with the command line when history has it. Runs in a subshell or a trap.
__conch_preexec() {
  local entry line= REPLY
  entry=$(__conch_last_history)
  # An unchanged entry is either this command again (ignoredups) or an older one, because this
  # one was kept out of history.
  # shortcut: then the command line is sent only if nothing but repeats can be kept out; a
  # repeat under `ignorespace`/`ignoreboth` has none. Revisit if command blocks need it.
  # With history off (`set +o history`) the entry is a stale one.
  if [[ :$SHELLOPTS: != *:history:* ]]; then
    :
  elif [[ $entry != "$__conch_history" ]] ||
    [[ -z ${HISTIGNORE-} && ${HISTCONTROL-} != *ignorespace* && ${HISTCONTROL-} != *ignoreboth* ]]; then
    if [[ $entry =~ ^\ *[0-9]+[*\ ]\ (.*)$ ]]; then
      line=${BASH_REMATCH[1]}
    fi
  fi
  if [ -n "$line" ]; then
    __conch_encode "$line"
    printf '\e]133;C;cmdline_url=%s\a' "$REPLY"
  else
    printf '\e]133;C\a'
  fi
}

# First in PROMPT_COMMAND, so $? is still the command's.
__conch_precmd() {
  local status=$? REPLY
  __conch_at_prompt=
  # Only after a command: not for an empty line or Ctrl-C.
  if [ -n "$__conch_ran" ]; then
    printf '\e]133;D;%d\a' "$status"
  fi
  __conch_ran=
  __conch_encode "$PWD"
  printf '\e]7;file://%s%s\a\e]133;A\a' "${HOSTNAME-}" "$REPLY"
  # The user's PROMPT_COMMAND sees the command's status too (with `set -e`, returning a
  # failure would end the shell).
  case $- in
    *e*) return 0 ;;
  esac
  return "$status"
}

# Last in PROMPT_COMMAND: B goes on the end of the prompt after anything that rewrites PS1.
__conch_prompt_end() {
  local mark='\[\e]133;B\a\]'
  [[ ${PS1-} == *"$mark"* ]] || PS1="${PS1-}$mark"
  # The continuation prompt is marked as a prompt too, so it isn't read as typed text.
  local more='\[\e]133;P;k=s\a\]'
  [[ ${PS2-} == *"$more"* ]] || PS2="$more${PS2-}$mark"
  # PS0 is only expanded with promptvars on: without it, it would show as text (and there are no
  # C and D marks).
  if [ -n "${__conch_ps0-}" ]; then
    if ! shopt -q promptvars; then
      PS0=${PS0//"$__conch_ps0"/}
    elif [[ ${PS0-} != *"$__conch_ps0"* ]]; then
      PS0="$__conch_ps0${PS0-}"
    fi
  fi
  __conch_history=$(__conch_last_history)
  __conch_at_prompt=1
}

# For bash before 4.4, which has no PS0: the DEBUG trap runs before every simple command, so it
# only counts the first one after a prompt.
__conch_debug() {
  [ -n "${__conch_at_prompt-}" ] && [ -z "${COMP_LINE-}" ] || return 0
  __conch_at_prompt=
  # An empty line: the next thing to run is our own prompt hook.
  [[ $BASH_COMMAND == __conch_* ]] && return 0
  __conch_ran=1
  __conch_preexec
}

# Appended around what is already there: a string, or from bash 5.1 possibly an array.
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
  PROMPT_COMMAND=(__conch_precmd "${PROMPT_COMMAND[@]}" __conch_prompt_end)
else
  PROMPT_COMMAND="__conch_precmd"$'\n'"${PROMPT_COMMAND-}"$'\n'"__conch_prompt_end"
fi

# PS0 is printed after a line is read and before it runs, never for an empty line. It is used
# rather than the DEBUG trap, which sees single commands rather than the line and is often taken
# by other tools. Its first part prints nothing: it sets __conch_ran in this shell (the $( ) is
# a subshell).
if ((BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4))); then
  # Put into PS0 before each prompt (__conch_prompt_end).
  __conch_ps0='${__conch_ran:0:$((__conch_ran = 1, 0))}$(__conch_preexec)'
elif [ -z "$(trap -p DEBUG)" ]; then
  # shortcut: with a DEBUG trap already set, or for a line that is only a ( subshell ), there
  # are no C and D marks on old bash.
  trap '__conch_debug "$_"' DEBUG
fi
