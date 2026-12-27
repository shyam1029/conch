# Marks for the terminal: OSC 133 (A prompt, B input, C command, D exit status) and OSC 7
# (folder). Loaded once, by .zshenv, in interactive shells.

(( ${+functions[__conch_precmd]} )) && return

# Percent-encodes $1 byte by byte into REPLY.
__conch_encode() {
  emulate -L zsh
  setopt no_multibyte
  local c
  local -i i
  local s=$1
  REPLY=
  for (( i = 1; i <= ${#s}; i++ )); do
    c=$s[i]
    if [[ $c == [A-Za-z0-9._~/-] ]]; then
      REPLY+=$c
    else
      REPLY+=%${(l:2::0:)$(( [##16] #c & 255 ))}
    fi
  done
}

__conch_preexec() {
  local ret=$? REPLY
  # The user's options (ksh_arrays, warn_create_global…) don't apply inside our hooks.
  emulate -L zsh
  typeset -g __conch_ran=1
  # $1 is the line as typed; it is empty when history is off.
  __conch_encode "${1:-$3}"
  builtin printf '\e]133;C;cmdline_url=%s\a' "$REPLY"
  return ret
}

# Known and accepted: what a user's own `precmd` function prints lands before our D and A marks.
__conch_precmd() {
  local ret=$? REPLY
  emulate -L zsh
  # Only after a command: not for an empty line or Ctrl-C.
  (( ${__conch_ran:-0} )) && builtin printf '\e]133;D;%d\a' $ret
  typeset -g __conch_ran=0
  __conch_encode "$PWD"
  builtin printf '\e]7;file://%s%s\a\e]133;A\a' "${HOST-}" "$REPLY"
  # B goes on the end of the prompt, so this runs after every hook that rewrites PS1,
  # including ones added later than ours (from the next prompt on: zsh is already going
  # through a copy of the list).
  if [[ ${precmd_functions[-1]-} != __conch_prompt_end ]]; then
    precmd_functions=(${precmd_functions:#__conch_prompt_end} __conch_prompt_end)
  fi
  # Added here, after the user's files, so a line-init widget of theirs is kept.
  if (( ! ${__conch_line_init_added:-0} )); then
    typeset -g __conch_line_init_added=1
    autoload -Uz add-zle-hook-widget && add-zle-hook-widget line-init __conch_line_init
  fi
  return ret
}

__conch_prompt_end() {
  local ret=$? percent=0
  # The user's setting, before `emulate` puts back the default.
  [[ -o prompt_percent ]] && percent=1
  emulate -L zsh
  local mark=$'%{\e]133;B\a%}'
  if (( ! percent )); then
    # `%{ %}` would show as text: the line editor sends B instead (__conch_line_init).
    PS1=${PS1//"$mark"}
  elif [[ ${PS1-} != *"$mark"* ]]; then
    PS1="${PS1-}$mark"
  fi
  return ret
}

# For a prompt that a hook rewrote after __conch_prompt_end ran (the first one, or a theme
# that always puts its own hook last): the line editor starts where the input does.
__conch_line_init() {
  emulate -L zsh
  if [[ ${CONTEXT-} == start && ${PS1-} != *$'\e]133;B'* ]]; then
    builtin print -n '\e]133;B\a'
  fi
}

typeset -ga precmd_functions preexec_functions
precmd_functions+=(__conch_precmd __conch_prompt_end)
preexec_functions+=(__conch_preexec)
