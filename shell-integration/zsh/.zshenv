# Conch shell integration for zsh. Conch starts zsh with ZDOTDIR pointing at this folder; this
# file puts the user's ZDOTDIR back before anything else, so all their own startup files load
# normally and shells started later are not affected.

if (( ${+CONCH_ZSH_ZDOTDIR} )); then
  export ZDOTDIR="$CONCH_ZSH_ZDOTDIR"
  unset CONCH_ZSH_ZDOTDIR
else
  unset ZDOTDIR
fi

# The name is kept while the user's .zshenv runs: $0 would be theirs afterwards.
__conch_script="${${(%):-%x}:h}/conch-integration.zsh"

# zsh would have read this one itself.
[[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"

[[ -o interactive && -r "$__conch_script" ]] && source "$__conch_script"
unset __conch_script
