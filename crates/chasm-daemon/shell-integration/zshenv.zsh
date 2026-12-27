# Marks prompts and commands with OSC 133 in the zsh of a Chasm terminal.
#
# chasmd starts zsh with ZDOTDIR naming the directory this file is in as
# `.zshenv`. It puts ZDOTDIR back before anything else, so zsh reads all of
# the user's files from where it always does, and adds its hooks after the
# user's own .zshenv ran. Everything the hooks define starts with `_chasm_`,
# and nothing is exported.

if [[ -n "${CHASM_ZDOTDIR+x}" ]]; then
  'builtin' 'export' ZDOTDIR="$CHASM_ZDOTDIR"
  'builtin' 'unset' 'CHASM_ZDOTDIR'
else
  'builtin' 'unset' 'ZDOTDIR'
fi

# One command, so zsh has parsed it all before the user's .zshenv can define
# an alias or set an option that changes how it reads.
{
  if [[ -r "${ZDOTDIR-$HOME}/.zshenv" ]]; then
    'builtin' 'source' '--' "${ZDOTDIR-$HOME}/.zshenv"
  fi
} always {
  if [[ -o 'interactive' && -z "${_chasm_ran+x}" ]]; then

    _chasm_install() {
      builtin emulate -L zsh
      # From 5.10 on, and in its test versions 5.9.9xx, zsh sends the marks
      # itself.
      if [[ "$ZSH_VERSION" != 5.[1-9](|[^0-9]*) || "$ZSH_VERSION" == 5.9.9[0-9][0-9]* ]]; then
        builtin unfunction -m '_chasm_*'
        builtin return 0
      fi
      # Whether a command ran since the last prompt.
      builtin typeset -gi _chasm_ran=0
      # Whether something replaces the prompt after our hook, or later. The
      # marks are then sent around it instead of in it.
      builtin typeset -gi _chasm_around=0
      builtin typeset -ga precmd_functions preexec_functions
      precmd_functions=(_chasm_end $precmd_functions _chasm_prompt)
      preexec_functions=(_chasm_preexec $preexec_functions)
    }

    # Whether the user's setup sends the marks. Looked at once, at the first
    # prompt, when that setup is complete.
    _chasm_sent_already() {
      [[ "${POWERLEVEL9K_TERM_SHELL_INTEGRATION-}" == true ]] && builtin return 0
      (( ${+ITERM_SHELL_INTEGRATION_INSTALLED} )) && builtin return 0
      [[ "${PS1-}" == *'133;'* ]] && builtin return 0
      builtin local hook
      for hook in precmd preexec $precmd_functions $preexec_functions; do
        # powerlevel10k's hooks can send them, but don't unless told to above.
        [[ "$hook" != (_chasm_*|_p9k_*) && "${functions[$hook]-}" == *'133;'* ]] &&
          builtin return 0
      done
      builtin return 1
    }

    # Takes the marks out of the prompt, unless something replaced it.
    _chasm_unmark() {
      (( ${+_chasm_ps1} )) || builtin return 0
      if [[ "${PS1-}" == "$_chasm_marked" ]]; then
        PS1=$_chasm_ps1
      else
        _chasm_around=1
      fi
      builtin unset _chasm_ps1 _chasm_marked
    }

    # The first precmd hook: what the others print isn't the command's.
    _chasm_end() {
      builtin local -i code=$?
      builtin emulate -L zsh
      # Plugins call the hooks from a widget to draw a new prompt.
      builtin zle && builtin return 0
      if (( ! ${+_chasm_checked} )); then
        builtin typeset -g _chasm_checked=1
        if _chasm_sent_already; then
          precmd_functions=(${precmd_functions:#_chasm_*})
          preexec_functions=(${preexec_functions:#_chasm_*})
          builtin unset _chasm_ran _chasm_around _chasm_checked
          builtin unfunction -m '_chasm_*'
          builtin return 0
        fi
        # It draws its prompt anew each time, from a hook it keeps last.
        (( ${+functions[_p9k_precmd]} )) && _chasm_around=1
      fi
      _chasm_unmark
      if (( _chasm_ran )); then
        _chasm_ran=0
        [[ -t 1 ]] && builtin print -n "\e]133;D;${code}\a"
      fi
      # Startup files that assign the array drop the hooks in it.
      (( ${preexec_functions[(Ie)_chasm_preexec]} )) ||
        preexec_functions=(_chasm_preexec $preexec_functions)
      builtin return 0
    }

    # The last precmd hook, unless another insists: the prompt is what the
    # others made it.
    _chasm_prompt() {
      builtin local percent=
      [[ -o prompt_percent ]] && percent=1
      builtin emulate -L zsh -o extended_glob
      builtin zle && builtin return 0
      if [[ -z "$percent" ]] || (( _chasm_around )); then
        [[ -t 1 ]] && builtin print -n '\e]133;A\a'
        if (( ! ${+_chasm_hooked} )); then
          builtin typeset -g _chasm_hooked=1
          builtin autoload -Uz add-zle-hook-widget 2>/dev/null &&
            add-zle-hook-widget line-init _chasm_line_init 2>/dev/null
        fi
        builtin return 0
      fi
      [[ "${precmd_functions[-1]}" == _chasm_prompt ]] ||
        precmd_functions=(${precmd_functions:#_chasm_prompt} _chasm_prompt)
      # In the prompt, so that they are sent again when zsh redraws it.
      builtin typeset -g _chasm_ps1="${PS1-}"
      builtin local ps1="$_chasm_ps1"
      # zsh ignores an odd `%` at the end, which would escape what follows.
      [[ "$ps1" == (|*[^%])%(%%)# ]] && ps1=${ps1%\%}
      PS1=$'%{\e]133;A\a%}'"$ps1"$'%{\e]133;B\a%}'
      builtin typeset -g _chasm_marked="$PS1"
      builtin return 0
    }

    # Runs once zsh has drawn the prompt, when the marks aren't in it.
    _chasm_line_init() {
      builtin emulate -L zsh
      (( ${+_chasm_ps1} )) || builtin print -n '\e]133;B\a'
      builtin return 0
    }

    _chasm_preexec() {
      builtin emulate -L zsh
      _chasm_unmark
      _chasm_ran=1
      [[ -t 1 ]] && builtin print -n '\e]133;C\a'
      (( ${precmd_functions[(Ie)_chasm_end]} )) ||
        precmd_functions=(_chasm_end ${precmd_functions:#_chasm_prompt} _chasm_prompt)
      builtin return 0
    }

    _chasm_install
    (( ${+functions[_chasm_install]} )) && 'builtin' 'unfunction' '_chasm_install'
  fi
}
