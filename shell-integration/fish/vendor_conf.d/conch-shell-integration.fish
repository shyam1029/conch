# Conch shell integration for fish. Conch starts fish with the folder holding this `fish` one first
# in XDG_DATA_DIRS; this file puts the user's value back before their config.fish runs.
#
# fish 4 marks prompts, commands and folders itself (OSC 133 and OSC 7), so only older versions
# get marks from here.

if set -q CONCH_FISH_XDG_DATA_DIRS
    set -gx XDG_DATA_DIRS "$CONCH_FISH_XDG_DATA_DIRS"
    set -e CONCH_FISH_XDG_DATA_DIRS
else
    set -e XDG_DATA_DIRS
end

status is-interactive
or exit

function __conch_mark_prompts
    function __conch_preexec --on-event fish_preexec
        printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- "$argv")
    end

    function __conch_postexec --on-event fish_postexec
        printf '\e]133;D;%d\a' $status
    end

    function __conch_prompt --on-event fish_prompt
        printf '\e]7;file://%s%s\a\e]133;A\a' $hostname (string escape --style=url -- $PWD)
        # B goes after the prompt. Wrapped at the first prompt, when the user's prompt
        # function is the final one; it runs first, so it sees the command's $status.
        if not functions -q __conch_user_prompt
            functions -q fish_prompt
            and functions -c fish_prompt __conch_user_prompt
            and function fish_prompt
                __conch_user_prompt
                printf '\e]133;B\a'
            end
        end
    end
end

string match -qr '^[0-3]\.' -- $version
and __conch_mark_prompts
