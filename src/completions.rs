use std::fs;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};

use crate::cli::LOGIN_FLAGS;
use crate::out::{errln, out, outln};
use crate::profile::{home_dir, load_config};

const BASH_TEMPLATE: &str = r#"_clauth() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD-1]}"
    if [ "$COMP_CWORD" -eq 1 ]; then
        local profiles codex
        profiles=$(clauth __complete 2>/dev/null)
        codex=$(clauth __complete --codex 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles} ${codex} start login capture delete rename disable enable limit-reset rolling-token static-token which list jobs switch sessions resume info daemon devices status mcp herdr rex proxy presets completions --theme" -- "${cur}") )
    elif [ "$prev" = "--theme" ]; then
        COMPREPLY=( $(compgen -W "full compatible" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "login" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "__CLATHA_LOGIN_FLAGS__" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "start" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--isolated --with-fallback --auto --dir --explain" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "daemon" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--standby --no-standby --replace --status --listen --cert --key --dump-openapi" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "rename" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--dry-run" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "start" ] && { [ "$prev" = "--isolated" ] || [ "$prev" = "--explain" ]; } && ! printf '%s\n' "${COMP_WORDS[@]:2:COMP_CWORD-2}" | grep -vxE -- '--(isolated|explain)' >/dev/null; then
        local profiles codex
        profiles=$(clauth __complete 2>/dev/null)
        codex=$(clauth __complete --codex 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles} ${codex}" -- "${cur}") )
    elif [ "$prev" = "--isolated" ] || [ "$prev" = "--with-fallback" ] || [ "$prev" = "--profile" ] || [ "$prev" = "--explain" ]; then
        local profiles
        profiles=$(clauth __complete 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles}" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && { [ "$prev" = "start" ] || [ "$prev" = "login" ] || [ "$prev" = "capture" ] || [ "$prev" = "delete" ] || [ "$prev" = "rename" ] || [ "$prev" = "disable" ] || [ "$prev" = "enable" ] || [ "$prev" = "rolling-token" ] || [ "$prev" = "static-token" ]; }; then
        local profiles codex
        profiles=$(clauth __complete 2>/dev/null)
        [ "$prev" = "start" ] || [ "$prev" = "delete" ] && codex=$(clauth __complete --codex 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles} ${codex}" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "limit-reset" ]; then
        COMPREPLY=( $(compgen -W "$(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "which" ]; then
        COMPREPLY=( $(compgen -W "--json --pid" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "sessions" ]; then
        local f remaining
        remaining=()
        for f in --json --tokens --live; do
            printf '%s\n' "${COMP_WORDS[@]:2:COMP_CWORD-2}" | grep -qxF -- "$f" || remaining+=("$f")
        done
        COMPREPLY=( $(compgen -W "${remaining[*]}" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "switch" ]; then
        local profiles codex sids
        profiles=$(clauth __complete 2>/dev/null)
        codex=$(clauth __complete --codex 2>/dev/null)
        sids=$(clauth __complete --live-sessions 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles} ${sids}" -- "${cur}") )
        COMPREPLY+=( $(compgen -W "${codex}" -- "${cur}") )
        COMPREPLY+=( $(compgen -W "--list" -- "${cur}") )
    elif [ "$prev" = "--list" ] && [ "${COMP_WORDS[1]}" = "switch" ]; then
        COMPREPLY=( $(compgen -W "--json" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 3 ] && [ "${COMP_WORDS[1]}" = "switch" ]; then
        local profiles
        profiles=$(clauth __complete 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles}" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "jobs" ]; then
        COMPREPLY=( $(compgen -W "--json" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "devices" ]; then
        COMPREPLY=( $(compgen -W "pair add revoke allow-sessions --json" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "devices" ] && { [ "${COMP_WORDS[2]}" = "pair" ] || [ "${COMP_WORDS[2]}" = "add" ]; } && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--control --sessions" -- "${cur}") )
        [ "${COMP_WORDS[2]}" = "pair" ] && COMPREPLY+=( $(compgen -W "--no-qr" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "herdr" ]; then
        COMPREPLY=( $(compgen -W "install uninstall config" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 3 ] && [ "${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "config" ]; then
        COMPREPLY=( $(compgen -W "get" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 4 ] && [ "${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "config" ] && [ "${COMP_WORDS[3]}" = "get" ]; then
        COMPREPLY=( $(compgen -W "popup_width pane_tag tag_watch_secs border_label delegate_dot delegate_row_text restore_notice" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "install" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--key --no-config --yes -y" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "uninstall" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--no-config --yes -y" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "rex" ]; then
        COMPREPLY=( $(compgen -W "install uninstall" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "rex" ] && { [ "${COMP_WORDS[2]}" = "install" ] || [ "${COMP_WORDS[2]}" = "uninstall" ]; } && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--yes -y" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "proxy" ]; then
        COMPREPLY=( $(compgen -W "list enable disable check" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "proxy" ] && [ "${COMP_WORDS[2]}" = "enable" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--port" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "proxy" ] && [ "${COMP_WORDS[2]}" = "list" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--json" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "proxy" ] && [ "${COMP_WORDS[2]}" = "check" ] && { [ "$prev" = "--admin-token-file" ] || [ "$prev" = "--key-file" ]; }; then
        COMPREPLY=( $(compgen -f -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "proxy" ] && [ "${COMP_WORDS[2]}" = "check" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--admin-token-file --key-file --destructive" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "presets" ]; then
        COMPREPLY=( $(compgen -W "rebind" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "presets" ] && [ "${COMP_WORDS[2]}" = "rebind" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--yes -y" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "presets" ] && [ "${COMP_WORDS[2]}" = "rebind" ]; then
        local profiles
        profiles=$(clauth __complete 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles}" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "resume" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--profile --with-fallback" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 2 ] && { [ "${COMP_WORDS[1]}" = "resume" ] || [ "${COMP_WORDS[1]}" = "info" ]; }; then
        COMPREPLY=( $(compgen -W "$(clauth __complete --resumable 2>/dev/null)" -- "${cur}") )
    elif [ "$COMP_CWORD" -eq 4 ] && [ "${COMP_WORDS[1]}" = "resume" ] && [ "${COMP_WORDS[2]}" = "--profile" ]; then
        COMPREPLY=( $(compgen -W "$(clauth __complete --resumable 2>/dev/null)" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "delete" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--yes -y --force" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "delete" ] && ! printf '%s\n' "${COMP_WORDS[@]:2:COMP_CWORD-2}" | grep -vxE -- '(--yes|-y|--force)' >/dev/null; then
        local profiles codex
        profiles=$(clauth __complete 2>/dev/null)
        codex=$(clauth __complete --codex 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles} ${codex}" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "static-token" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--clear --yes" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "capture" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--new" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "disable" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--yes -y" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "limit-reset" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--list --yes -y" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "status" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--json --all --disabled" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "list" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--all --disabled" -- "${cur}") )
    fi
    return 0
}
complete -F _clauth clauth
"#;

const ZSH_TEMPLATE: &str = r#"#compdef clauth
_clauth() {
    local profile_on_line=0
    (( ${${(@)words[1,CURRENT-1]}[(I)--profile]} + ${${(@)words[CURRENT+1,-1]}[(I)--profile]} != 0 )) && profile_on_line=1
    if (( CURRENT == 2 )); then
        local -a profiles codex
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        codex=(${(f)"$(clauth __complete --codex 2>/dev/null)"})
        _describe 'profile' profiles
        _describe 'codex' codex
        _values 'subcommand' \
            'start[launch claude with that profile]' \
            'login[log in via browser OAuth or an API key]' \
            'capture[save the login Claude Code is using now as a profile]' \
            'delete[remove a profile and its credentials]' \
            'rename[rename a profile]' \
            'disable[hide a profile from auto-switch and usage polling]' \
            'enable[restore a disabled profile]' \
            'limit-reset[spend a banked usage-limit reset]' \
            'rolling-token[serve a profile a rolling token from its usage chain]' \
            'static-token[restore the static setup-token mint, or --clear the long-lived token]' \
            'which[print profile owning the loaded credentials]' \
            'list[list accounts as a table with per-profile usage]' \
            'jobs[list the delegate jobs clauth is holding (add --json)]' \
            'switch[switch the global account, or move a live session to another profile]' \
            'sessions[list Claude Code sessions (add --json / --tokens)]' \
            'resume[resume a session under a chosen profile]' \
            'info[print resume command + storage path for a session]' \
            'daemon[run the headless scheduler with no TUI]' \
            'devices[pair, list, grant sessions to, and revoke the devices that may call the REST API]' \
            'status[print the usage / auto-switch snapshot as JSON]' \
            'mcp[run the stdio MCP server]' \
            'herdr[install the herdr plugin and bind a key to it]' \
            'rex[install the Rex plugin or uninstall it]' \
            'proxy[register clauth-compatible proxies and check them against the contract]' \
            'presets[built-in preset maintenance]' \
            'completions[emit shell completion script]'
        _values 'option' '--theme[force a color depth instead of auto-detecting]'
    elif (( CURRENT >= 3 )) && [[ "${words[CURRENT-1]}" == "--theme" ]]; then
        _values 'tier' 'full[24-bit truecolor]' 'compatible[xterm-256 palette, safe on every terminal]'
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == rename ]] && [[ "${words[CURRENT]}" == -* ]]; then
        _values 'flag' '--dry-run[print what the rename would do and change nothing]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == (start|login|capture|delete|rename|disable|enable|rolling-token|static-token) ]]; then
        local -a profiles codex
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        [[ "${words[2]}" == (start|delete) ]] && codex=(${(f)"$(clauth __complete --codex 2>/dev/null)"})
        _describe 'profile' profiles
        [[ "${words[2]}" == (start|delete) ]] && _describe 'codex' codex
        [[ "${words[2]}" == start ]] && _values 'flag' '--isolated[clean isolated runtime; drops operator config]' \
            '--with-fallback[follow the fallback chain; needs a running daemon]' \
            '--auto[pick the account by the models this session may run]' \
            '--dir[pick the account by the working directory]' \
            '--explain[print the account that would be launched, without launching]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == limit-reset ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)"})
        _describe 'profile' profiles
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == start ]] && (( ! ${#${(@)words[3,CURRENT-1]:#(--isolated|--with-fallback|--explain)}} )); then
        local -a profiles codex
        local ret=1
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        (( ! ${#${(@)words[3,CURRENT-1]:#(--isolated|--explain)}} )) && codex=(${(f)"$(clauth __complete --codex 2>/dev/null)"})
        _describe 'profile' profiles && ret=0
        _describe 'codex' codex && ret=0
        return ret
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == resume && "${words[CURRENT-1]}" == --profile ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        _describe 'profile' profiles
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == herdr ]]; then
        _values 'subcommand' 'install[install the plugin and wire it into herdr'"'"'s config]' \
            'uninstall[remove the plugin and the config lines it added]' \
            'config[print one herdr knob]'
    elif (( CURRENT == 4 )) && [[ "${words[2]}" == herdr && "${words[3]}" == config ]]; then
        _values 'subcommand' 'get[print the knob value on one line]'
    elif (( CURRENT == 5 )) && [[ "${words[2]}" == herdr && "${words[3]}" == config && "${words[4]}" == get ]]; then
        _values 'key' 'popup_width[how the entrypoint pane opens]' 'pane_tag[publish the profile tag token]' 'tag_watch_secs[per-pane tag watcher interval]' 'border_label[split-pane border account label]' 'delegate_dot[delegate pane metadata]' 'delegate_row_text[delegate text beside the sidebar row]' 'restore_notice[restore dropped-options notice]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == herdr && "${words[3]}" == install ]]; then
        _values 'flag' '--key[key that opens the dashboard]' '--no-config[leave herdr'"'"'s config.toml alone]' '--yes[skip every prompt]' '-y[skip every prompt]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == herdr && "${words[3]}" == uninstall ]]; then
        _values 'flag' '--no-config[leave herdr'"'"'s config.toml alone]' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == rex ]]; then
        _values 'subcommand' 'install[write the plugin beside Rex'"'"'s init.lua and load it]' \
            'uninstall[remove the plugin and the block install added]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == rex && "${words[3]}" == (install|uninstall) ]]; then
        _values 'flag' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == proxy ]]; then
        _values 'subcommand' 'list[show every clauth proxy on PATH or registered, with its live state]' \
            'enable[record a proxy found on PATH, for the daemon to run]' \
            'disable[stop running a proxy, keeping its port, admin token and state]' \
            'check[check a running proxy against the clauth proxy contract]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == presets ]]; then
        _values 'subcommand' 'rebind[move accounts onto the model ids the built-in presets bind now]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == presets && "${words[3]}" == rebind ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        _describe 'profile' profiles
        _values 'flag' '--yes[apply the listed changes]' '-y[apply the listed changes]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == proxy && "${words[3]}" == enable ]]; then
        _values 'flag' '--port[loopback port to serve on, first enable only]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == proxy && "${words[3]}" == list ]]; then
        _values 'flag' '--json[emit the stable machine-readable array]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == proxy && "${words[3]}" == check && "${words[CURRENT-1]}" == (--admin-token-file|--key-file) ]]; then
        _files
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == proxy && "${words[3]}" == check ]]; then
        _values 'flag' '--admin-token-file[file holding the proxy admin token]' \
            '--key-file[file holding an inference key of one of its accounts]' \
            '--destructive[also run the mutating routes for real on this account]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == devices ]]; then
        _values 'subcommand' 'pair[print a one-time pairing code and wait for it]' \
            'add[mint a token for a device here and print it once]' \
            'revoke[remove a device]' \
            'allow-sessions[grant a control device the sessions flag]'
        _values 'flag' '--json[emit the device list as JSON]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == devices && "${words[3]}" == (pair|add) ]]; then
        _values 'flag' '--control[the device may switch accounts, not only read]' \
            '--sessions[the device may mint sessions through the API]'
        [[ "${words[3]}" == pair ]] && _values 'flag' '--no-qr[print the pairing link without its QR code]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == which ]]; then
        _values 'flag' '--json[emit JSON instead of plain name]' '--pid[resolve the account a running process spends]'
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == sessions ]]; then
        local -a flags
        flags=()
        (( ${#${(@M)words[3,CURRENT-1]:#--json}} )) || flags+=('--json[emit the stable machine-readable array]')
        (( ${#${(@M)words[3,CURRENT-1]:#--tokens}} )) || flags+=('--tokens[add token totals + cost; reads every transcript in full]')
        (( ${#${(@M)words[3,CURRENT-1]:#--live}} )) || flags+=('--live[only the sessions running now; opens no transcript]')
        (( ${#flags} )) && _values 'flag' $flags
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == switch ]]; then
        local -a profiles codex sids
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        codex=(${(f)"$(clauth __complete --codex 2>/dev/null)"})
        sids=(${(f)"$(clauth __complete --live-sessions 2>/dev/null)"})
        _describe 'profile' profiles
        _describe 'codex' codex
        _describe 'session' sids
        _values 'flag' '--list[the live sessions switch can move]'
    elif (( CURRENT == 4 )) && [[ "${words[2]}" == switch && "${words[3]}" == --list ]]; then
        _values 'flag' '--json[print the list as a JSON array]'
    elif (( CURRENT == 4 )) && [[ "${words[2]}" == switch ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        _describe 'profile' profiles
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == jobs ]]; then
        _values 'flag' '--json[emit the stable machine-readable array]'
    elif (( CURRENT == 3 )) && [[ "${words[2]}" == (resume|info) ]]; then
        local -a sids
        sids=(${(f)"$(clauth __complete --resumable 2>/dev/null)"})
        _describe 'session' sids
        [[ "${words[2]}" == resume ]] && (( ! profile_on_line )) && _values 'flag' '--profile[resume under this profile instead of prompting]' '--with-fallback[follow the fallback chain, as clauth start --with-fallback does]'
    elif (( CURRENT == 5 )) && [[ "${words[2]}" == resume && "${words[3]}" == --profile ]]; then
        local -a sids
        sids=(${(f)"$(clauth __complete --resumable 2>/dev/null)"})
        _describe 'session' sids
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == resume ]] && (( ! profile_on_line )); then
        _values 'flag' '--profile[resume under this profile instead of prompting]' '--with-fallback[follow the fallback chain, as clauth start --with-fallback does]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == login ]]; then
        _values 'flag' __CLATHA_LOGIN_FLAGS__
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == delete ]]; then
        local -a profiles codex
        local ret=1
        _values 'flag' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]' '--force[override the live-session guard]' && ret=0
        if (( ! ${#${(@)words[3,CURRENT-1]:#(--yes|-y|--force)}} )); then
            profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
            codex=(${(f)"$(clauth __complete --codex 2>/dev/null)"})
            _describe 'profile' profiles && ret=0
            _describe 'codex' codex && ret=0
        fi
        return ret
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == static-token ]]; then
        _values 'flag' '--clear[remove the long-lived token]' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == capture ]]; then
        _values 'flag' '--new[keep the login as a new account even when it looks like an existing account'"'"'s]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == disable ]]; then
        _values 'flag' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]'
    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == limit-reset ]]; then
        _values 'flag' '--list[show the resets and which one would be used; spend none]' '--yes[skip the confirm prompt]' '-y[skip the confirm prompt]'
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == daemon ]]; then
        _values 'flag' \
            '--standby[wait and take over when the running daemon exits]' \
            '--no-standby[explicit spelling of the default]' \
            '--replace[terminate the running daemon and take over]' \
            '--status[print the running daemon, or exit 1 when none is]' \
            '--listen[also serve the REST API over TLS, default 0.0.0.0:8443]' \
            '--cert[serve this certificate instead of the lego one; needs --key]' \
            '--key[private key for --cert]' \
            '--dump-openapi[print the OpenAPI document the REST API serves, and start nothing]'
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == status ]]; then
        _values 'flag' '--json[print the status snapshot as JSON]' '--all[also list disabled profiles]' '--disabled[also list disabled profiles]'
    elif (( CURRENT >= 3 )) && [[ "${words[2]}" == list ]]; then
        _values 'flag' '--all[also list disabled profiles]' '--disabled[also list disabled profiles]'
    fi
}
_clauth "$@"
"#;

const FISH_TEMPLATE: &str = r#"function __clauth_profiles
    clauth __complete 2>/dev/null
end
function __clauth_codex
    clauth __complete --codex 2>/dev/null
end
function __clauth_sessions
    clauth __complete --live-sessions 2>/dev/null
end
function __clauth_resumable
    clauth __complete --resumable 2>/dev/null
end
function __clauth_start_takes_name
    set -l rest (commandline -opc)[3..]
    while set -q rest[1]
        switch $rest[1]
            case --isolated --explain
                set -e rest[1]
            case --theme
                set -e rest[1]
                set -q rest[1]; or return 1
                contains -- $rest[1] full compatible; or return 1
                set -e rest[1]
            case '*'
                return 1
        end
    end
    return 0
end
complete -c clauth -f
complete -c clauth -f -n __fish_is_first_token -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n '__fish_is_first_token; and set -l t (commandline -opc); and test "$t[-1]" != "--theme"' -a "(__clauth_codex)" -d Profile
complete -c clauth -f -n __fish_is_first_token -a start -d "Launch claude with that profile's runtime"
complete -c clauth -f -n __fish_is_first_token -a login -d "Log in via browser OAuth or an API key"
complete -c clauth -f -n __fish_is_first_token -a capture -d "Save the login Claude Code is using now as a profile"
complete -c clauth -f -n __fish_is_first_token -a delete -d "Remove a profile and its credentials"
complete -c clauth -f -n __fish_is_first_token -a rename -d "Rename a profile"
complete -c clauth -f -n __fish_is_first_token -a disable -d "Hide a profile from auto-switch and usage polling"
complete -c clauth -f -n __fish_is_first_token -a enable -d "Restore a disabled profile"
complete -c clauth -f -n __fish_is_first_token -a limit-reset -d "Spend a banked usage-limit reset"
complete -c clauth -f -n __fish_is_first_token -a rolling-token -d "Serve a profile a rolling token from its usage chain"
complete -c clauth -f -n __fish_is_first_token -a static-token -d "Restore the static setup-token mint, or --clear the long-lived token"
complete -c clauth -f -n __fish_is_first_token -a which -d "Print profile owning the loaded credentials"
complete -c clauth -f -n __fish_is_first_token -a list -d "List accounts as a table with per-profile usage"
complete -c clauth -f -n __fish_is_first_token -a jobs -d "List the delegate jobs clauth is holding"
complete -c clauth -f -n __fish_is_first_token -a switch -d "Switch the global account, or move a live session to another profile"
complete -c clauth -f -n __fish_is_first_token -a sessions -d "List Claude Code sessions"
complete -c clauth -f -n __fish_is_first_token -a resume -d "Resume a session under a chosen profile"
complete -c clauth -f -n __fish_is_first_token -a info -d "Print resume command + storage path"
complete -c clauth -f -n __fish_is_first_token -a completions -d "Emit shell completion script"
complete -c clauth -f -n __fish_is_first_token -a daemon -d "Run the headless scheduler with no TUI"
complete -c clauth -f -n __fish_is_first_token -a devices -d "Pair, list, grant sessions to, and revoke the devices that may call the REST API"
complete -c clauth -f -n __fish_is_first_token -a status -d "Print the usage / auto-switch snapshot as JSON"
complete -c clauth -f -n __fish_is_first_token -a mcp -d "Run the stdio MCP server"
complete -c clauth -f -n __fish_is_first_token -a herdr -d "Install the herdr plugin, read its knobs, or uninstall it"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr" -a install -d "Install the plugin and wire it into herdr's config"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr" -a uninstall -d "Remove the plugin and the config lines it added"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr" -a config -d "Print one herdr knob"
complete -c clauth -f -n "__fish_seen_subcommand_from config" -a get -d "Print the knob value on one line"
complete -c clauth -f -n "__fish_seen_subcommand_from get" -a "popup_width pane_tag tag_watch_secs border_label delegate_dot delegate_row_text restore_notice" -d "Knob name"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from install" -a --key -d "Key that opens the dashboard"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from install" -a --no-config -d "Leave herdr's config.toml alone"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from install" -a --yes -d "Skip every prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from uninstall" -a --no-config -d "Leave herdr's config.toml alone"
complete -c clauth -f -n "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from uninstall" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n __fish_is_first_token -a rex -d "Install the Rex plugin or uninstall it"
complete -c clauth -f -n "__fish_seen_subcommand_from rex; and not __fish_seen_subcommand_from install uninstall" -a install -d "Write the plugin beside Rex's init.lua and load it"
complete -c clauth -f -n "__fish_seen_subcommand_from rex; and not __fish_seen_subcommand_from install uninstall" -a uninstall -d "Remove the plugin and the block install added"
complete -c clauth -f -n "__fish_seen_subcommand_from rex; and __fish_seen_subcommand_from install uninstall" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n __fish_is_first_token -a proxy -d "Register clauth-compatible proxies and check them against the contract"
complete -c clauth -f -n __fish_is_first_token -a presets -d "Built-in preset maintenance"
complete -c clauth -f -n "__fish_seen_subcommand_from presets" -a rebind -d "Move accounts onto the model ids the built-in presets bind now"
complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a "(__clauth_profiles)" -d "Only these accounts"
complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a --yes -d "Apply the listed changes"
complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a -y -d "Apply the listed changes"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy" -a list -d "Show every clauth proxy on PATH or registered, with its live state"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy" -a enable -d "Record a proxy found on PATH, for the daemon to run"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy" -a disable -d "Stop running a proxy, keeping its port, admin token and state"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy" -a check -d "Check a running proxy against the clauth proxy contract"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy; and __fish_seen_subcommand_from enable" -a --port -d "Loopback port to serve on, first enable only"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy; and __fish_seen_subcommand_from list" -a --json -d "Emit the stable machine-readable array"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy; and __fish_seen_subcommand_from check" -a --admin-token-file -d "File holding the proxy admin token"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy; and __fish_seen_subcommand_from check" -a --key-file -d "File holding an inference key of one of its accounts"
complete -c clauth -f -n "__fish_seen_subcommand_from proxy; and __fish_seen_subcommand_from check" -a --destructive -d "Also run the mutating routes for real on this account"
complete -c clauth -F -n 'set -l t (commandline -opc); and contains -- "$t[-1]" --admin-token-file --key-file'
complete -c clauth -f -n __fish_is_first_token -a --theme -d "Force a color depth instead of auto-detecting"
complete -c clauth -f -n 'set -l t (commandline -opc); and test "$t[-1]" = "--theme"' -a "full compatible"
complete -c clauth -f -n "__fish_seen_subcommand_from start login capture delete disable enable rolling-token static-token; and not __fish_seen_subcommand_from proxy" -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from rename; and test (count (commandline -opc)) -lt 3" -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from start; and not __fish_seen_subcommand_from proxy; and __clauth_start_takes_name" -a "(__clauth_codex)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from delete; and not __fish_seen_subcommand_from proxy; and not string match -qvr -- '^(--yes|-y|--force)\$' (commandline -opc)[3..]" -a "(__clauth_codex)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from limit-reset" -a "(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from start" -a --isolated -d "Clean isolated runtime; drops operator config"
complete -c clauth -f -n "__fish_seen_subcommand_from start" -a --with-fallback -d "Follow the fallback chain; needs a running daemon"
complete -c clauth -f -n "__fish_seen_subcommand_from start" -a --auto -d "Pick the account by the models this session may run"
complete -c clauth -f -n "__fish_seen_subcommand_from start" -a --dir -d "Pick the account by the working directory"
complete -c clauth -f -n "__fish_seen_subcommand_from start" -a --explain -d "Print the account that would be launched, without launching"
complete -c clauth -f -n "__fish_seen_subcommand_from which" -a --json -d "Emit JSON"
complete -c clauth -f -n "__fish_seen_subcommand_from which" -a --pid -d "Resolve the account a running process spends"
complete -c clauth -f -n "__fish_seen_subcommand_from sessions" -a --json -d "Emit the stable machine-readable array"
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a "(__clauth_sessions)" -d Session
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a "(__clauth_codex)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -ge 3; and not contains -- --list (commandline -opc)" -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a --list -d "List the live sessions `clauth switch <sid> <profile>` can move"
complete -c clauth -f -n "__fish_seen_subcommand_from switch; and contains -- --list (commandline -opc); and not contains -- --json (commandline -opc)" -a --json -d "Print the list as a JSON array instead of the table"
complete -c clauth -f -n "__fish_seen_subcommand_from jobs" -a --json -d "Emit the stable machine-readable array"
complete -c clauth -f -n "__fish_seen_subcommand_from sessions" -a --tokens -d "Add token totals + cost; reads every transcript in full"
complete -c clauth -f -n "__fish_seen_subcommand_from sessions" -a --live -d "Only the sessions running now; opens no transcript"
complete -c clauth -f -n "__fish_seen_subcommand_from resume; and not contains -- --profile (commandline -opc)" -a --profile -d "Resume under this profile instead of prompting"
complete -c clauth -f -n "__fish_seen_subcommand_from resume; and not contains -- --with-fallback (commandline -opc)" -a --with-fallback -d "Follow the fallback chain, as clauth start --with-fallback does"
complete -c clauth -f -n "__fish_seen_subcommand_from resume; and test (count (commandline -opc)) -lt 3" -a "(__clauth_resumable)" -d Session
complete -c clauth -f -n '__fish_seen_subcommand_from resume; and set -l t (commandline -opc); and test "$t[-1]" = --profile' -a "(__clauth_profiles)" -d Profile
complete -c clauth -f -n "__fish_seen_subcommand_from info; and test (count (commandline -opc)) -lt 3" -a "(__clauth_resumable)" -d Session
complete -c clauth -f -n 'set -l t (commandline -opc); and test (count $t) -eq 4; and contains -- "$t[2]" resume; and contains -- "$t[3]" --profile' -a "(__clauth_resumable)" -d Session
__CLATHA_LOGIN_FLAGS__
complete -c clauth -f -n "__fish_seen_subcommand_from capture" -a --new -d "Keep the login as a new account even when it looks like an existing account's"
complete -c clauth -f -n "__fish_seen_subcommand_from delete" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from delete" -a -y -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from delete" -a --force -d "Override the live-session guard"
complete -c clauth -f -n "__fish_seen_subcommand_from rename" -a --dry-run -d "Print what the rename would do and change nothing"
complete -c clauth -f -n "__fish_seen_subcommand_from static-token" -a --clear -d "Remove the long-lived token"
complete -c clauth -f -n "__fish_seen_subcommand_from static-token" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from static-token" -a -y -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from disable; and not __fish_seen_subcommand_from proxy" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from disable; and not __fish_seen_subcommand_from proxy" -a -y -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from limit-reset" -a --list -d "Show the resets and which one would be used; spend none"
complete -c clauth -f -n "__fish_seen_subcommand_from limit-reset" -a --yes -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from limit-reset" -a -y -d "Skip the confirm prompt"
complete -c clauth -f -n "__fish_seen_subcommand_from status" -a --json -d "Print the status snapshot as JSON"
complete -c clauth -f -n "__fish_seen_subcommand_from status" -a --all -d "Also list disabled profiles"
complete -c clauth -f -n "__fish_seen_subcommand_from status" -a --disabled -d "Also list disabled profiles"
complete -c clauth -f -n "__fish_seen_subcommand_from list; and not __fish_seen_subcommand_from proxy" -a --all -d "Also list disabled profiles"
complete -c clauth -f -n "__fish_seen_subcommand_from list; and not __fish_seen_subcommand_from proxy" -a --disabled -d "Also list disabled profiles"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --standby -d "Wait and take over when the running daemon exits"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --no-standby -d "Explicit spelling of the default"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --replace -d "Terminate the running daemon and take over"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --status -d "Print the running daemon, or exit 1 when none is"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --listen -d "Also serve the REST API over TLS, default 0.0.0.0:8443"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --cert -d "Serve this certificate instead of the lego one; needs --key"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --key -d "Private key for --cert"
complete -c clauth -f -n "__fish_seen_subcommand_from daemon" -a --dump-openapi -d "Print the OpenAPI document the REST API serves, and start nothing"
complete -c clauth -f -n "__fish_seen_subcommand_from devices" -a pair -d "Print a one-time pairing code and wait for it"
complete -c clauth -f -n "__fish_seen_subcommand_from devices" -a add -d "Mint a token for a device here and print it once"
complete -c clauth -f -n "__fish_seen_subcommand_from devices" -a revoke -d "Remove a device"
complete -c clauth -f -n "__fish_seen_subcommand_from devices" -a allow-sessions -d "Grant a control device the sessions flag"
complete -c clauth -f -n "__fish_seen_subcommand_from devices" -a --json -d "Emit the device list as JSON"
complete -c clauth -f -n "__fish_seen_subcommand_from devices; and __fish_seen_subcommand_from pair add" -a --control -d "The device may switch accounts, not only read"
complete -c clauth -f -n "__fish_seen_subcommand_from devices; and __fish_seen_subcommand_from pair add" -a --sessions -d "The device may mint sessions through the API"
complete -c clauth -f -n "__fish_seen_subcommand_from devices; and __fish_seen_subcommand_from pair" -a --no-qr -d "Print the pairing link without its QR code"
"#;

/// The placeholder each script carries where its `login` flag list goes; the
/// built scripts below splice `crate::cli::LOGIN_FLAGS` over it, so a script
/// that still shows the marker never got its login completions.
const LOGIN_FLAGS_MARKER: &str = "__CLATHA_LOGIN_FLAGS__";

/// `login` flag help, per dialect: zsh's `_values` spec and fish's `-d` copy
/// differ in casing and wording, so the help stays here while the flag NAMES
/// stay in `crate::cli::LOGIN_FLAGS`. A flag without an entry still completes,
/// bare.
const ZSH_LOGIN_DESCS: &[(&str, &str)] = &[
    ("--base-url", "API base url"),
    ("--api-key", "API key (prompted echo-off if omitted)"),
    (
        "--setup-token",
        "capture a claude setup-token mint as a long-lived login",
    ),
    ("--codex", "create or re-authenticate a codex profile"),
    (
        "--browser",
        "with --codex: mint a fresh codex chain via the browser",
    ),
    ("--yes", "replace an existing long-lived token unprompted"),
    ("-y", "replace an existing long-lived token unprompted"),
    ("--model", "set the default model before signing in"),
];

const FISH_LOGIN_DESCS: &[(&str, &str)] = &[
    ("--base-url", "API base url"),
    ("--api-key", "API key (prompted echo-off if omitted)"),
    (
        "--setup-token",
        "Capture a claude setup-token mint as a long-lived login",
    ),
    ("--codex", "Create or re-authenticate a codex profile"),
    (
        "--browser",
        "With --codex: mint a fresh codex chain via the browser",
    ),
    ("--yes", "Replace an existing long-lived token unprompted"),
    ("-y", "Replace an existing long-lived token unprompted"),
    ("--model", "Set default model before signing in"),
];

fn desc_of<'a>(descs: &'a [(&str, &str)], flag: &str) -> Option<&'a str> {
    descs.iter().find(|(f, _)| *f == flag).map(|(_, d)| *d)
}

fn bash_login_flags() -> String {
    LOGIN_FLAGS.join(" ")
}

fn zsh_login_flags() -> String {
    LOGIN_FLAGS
        .iter()
        .map(|f| match desc_of(ZSH_LOGIN_DESCS, f) {
            Some(d) => format!("'{f}[{d}]'"),
            None => format!("'{f}'"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fish_login_flags() -> String {
    LOGIN_FLAGS
        .iter()
        .map(|f| match desc_of(FISH_LOGIN_DESCS, f) {
            Some(d) => format!(
                "complete -c clauth -f -n \"__fish_seen_subcommand_from login\" -a {f} -d \"{d}\""
            ),
            None => {
                format!("complete -c clauth -f -n \"__fish_seen_subcommand_from login\" -a {f}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

static BASH: LazyLock<String> =
    LazyLock::new(|| BASH_TEMPLATE.replace(LOGIN_FLAGS_MARKER, &bash_login_flags()));
static ZSH: LazyLock<String> =
    LazyLock::new(|| ZSH_TEMPLATE.replace(LOGIN_FLAGS_MARKER, &zsh_login_flags()));
static FISH: LazyLock<String> =
    LazyLock::new(|| FISH_TEMPLATE.replace(LOGIN_FLAGS_MARKER, &fish_login_flags()));

/// The script this binary emits for `shell`, the bytes `clauth completions
/// <shell>` prints and `install` writes.
pub(crate) fn emission(shell: &str) -> Result<&'static str> {
    match shell {
        "bash" => Ok(BASH.as_str()),
        "zsh" => Ok(ZSH.as_str()),
        "fish" => Ok(FISH.as_str()),
        _ => bail!("unsupported shell '{shell}', expected: bash, zsh, fish"),
    }
}

pub(crate) fn print_script(shell: &str) -> Result<()> {
    out!("{}", emission(shell)?);
    Ok(())
}

pub(crate) fn print_profile_names() {
    let Ok(config) = load_config() else {
        return;
    };
    for name in config.names() {
        outln!("{name}");
    }
}

/// Session ids for `clauth switch`'s first completion position: the running
/// sessions `switch` accepts, through the same gate `clauth switch --list`
/// filters on ([`crate::sessions_cli::switch_list_rows`]), so tab never offers
/// a dead, codex or background id `switch` would refuse. Sorted so the order a
/// shell shows is stable; an unlistable registry answers empty, never an
/// error, like [`print_profile_names`].
fn switchable_session_ids() -> Vec<String> {
    let Some(rows) = crate::live_sessions::live_rows() else {
        return Vec::new();
    };
    let mut ids: Vec<String> = crate::sessions_cli::switch_list_rows(rows)
        .into_iter()
        .map(|row| row.session_id)
        .collect();
    ids.sort();
    ids
}

pub(crate) fn print_switchable_session_ids() {
    for sid in switchable_session_ids() {
        outln!("{sid}");
    }
}

/// `clauth resume` / `clauth info` completion words: the word `latest`, then
/// every top-level session id of the global store, sorted. `latest` resolves
/// to the newest of these same top-level sessions.
fn resume_targets() -> Vec<String> {
    let mut targets = vec!["latest".to_string()];
    targets.extend(crate::sessions::resumable_session_ids());
    targets
}

pub(crate) fn print_resume_targets() {
    for target in resume_targets() {
        outln!("{target}");
    }
}

/// `__complete --codex`: the codex roster, whose names the claude roster above
/// never holds.
pub(crate) fn print_codex_profile_names() {
    for name in codex_profile_names() {
        outln!("{name}");
    }
}

/// The codex roster as completion words; empty when it can't be read, the
/// way `print_profile_names` stays silent.
pub(crate) fn codex_profile_names() -> Vec<String> {
    crate::codex_profiles::CodexState::load()
        .map(|state| state.profiles().iter().map(|n| n.to_string()).collect())
        .unwrap_or_default()
}

pub(crate) fn install(shell: Option<&str>) -> Result<()> {
    let shell = match shell {
        Some(s) => s.to_string(),
        None => detect_shell()?,
    };

    match rc_name(&shell) {
        Some(rc) => install_rc(&shell, emission(&shell)?, rc),
        None if shell == "fish" => install_fish(),
        None => bail!("unsupported shell '{shell}', expected: bash, zsh, fish"),
    }
}

/// The shell rc file `install` keeps clauth's `source` line in; only the
/// shells that read one have an entry.
fn rc_name(shell: &str) -> Option<&'static str> {
    match shell {
        "bash" => Some(".bashrc"),
        "zsh" => Some(".zshrc"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptState {
    Current,
    Stale,
    Missing,
}

/// Where `install` puts `shell`'s script: the one path builder the writer and
/// the state reader share, so neither can drift onto another location.
fn script_path(home: &std::path::Path, shell: &str) -> Result<std::path::PathBuf> {
    match shell {
        "bash" | "zsh" => Ok(home
            .join(".clauth")
            .join("completions")
            .join(format!("clauth.{shell}"))),
        "fish" => Ok(home
            .join(".config")
            .join("fish")
            .join("completions")
            .join("clauth.fish")),
        other => bail!("unsupported shell '{other}', expected: bash, zsh, fish"),
    }
}

/// Whether the script installed for `shell` is this binary's own emission.
/// `Missing` when nothing sits at the writer's path; any other read failure is
/// an error, never a stale claim (bytes we could not read prove nothing).
pub(crate) fn script_state(shell: &str) -> Result<ScriptState> {
    let path = script_path(&home_dir()?, shell)?;
    let installed = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ScriptState::Missing),
        Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
    };
    if installed == emission(shell)? {
        Ok(ScriptState::Current)
    } else {
        Ok(ScriptState::Stale)
    }
}

/// An installed completion script and the shell it belongs to, as the Services
/// plugin card reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledScript {
    pub(crate) shell: String,
    pub(crate) state: ScriptState,
}

/// The shell `$SHELL` names and its script's state; `None` when no supported
/// shell is named or the script cannot be read (the card then shows nothing).
pub(crate) fn detected_installed_script() -> Option<InstalledScript> {
    let shell = detect_shell().ok()?;
    let state = script_state(&shell).ok()?;
    Some(InstalledScript { shell, state })
}

/// `rel`'s components joined with `/`, the separator the confirm always reads:
/// `Path::display` separates with `\` on Windows.
fn slash_joined(rel: &std::path::Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// What `install(Some(shell))` writes, in the Services confirm's wording: the
/// script's path from the writer's own builder, plus the rc edit bash and zsh
/// also make.
pub(crate) fn install_summary(shell: &str) -> Result<String> {
    let home = home_dir()?;
    let path = script_path(&home, shell)?;
    let shown = path.strip_prefix(&home).map_or_else(
        |_| path.display().to_string(),
        |rel| format!("~/{}", slash_joined(rel)),
    );
    Ok(match rc_name(shell) {
        Some(rc) => format!("writes {shown} and adds a source line to ~/{rc} if it has none."),
        None => format!("writes {shown}."),
    })
}

fn detect_shell() -> Result<String> {
    let path = std::env::var("SHELL").context(
        "$SHELL not set; pass the shell explicitly: clauth completions install <bash|zsh|fish>",
    )?;
    detect_shell_name(&path)
}

/// The shell a `$SHELL`-style path names: its last path component, split on
/// either separator (Git Bash on Windows hands a native `...\bash.exe`,
/// measured 2026-11-01), with a trailing `.exe` dropped case-insensitively; the
/// stem is matched case-insensitively and the canonical lowercase name
/// returned, while a refusal echoes the stem exactly as `$SHELL` spelled it.
fn detect_shell_name(path: &str) -> Result<String> {
    let last = path.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = last
        .len()
        .checked_sub(4)
        .filter(|&cut| {
            last.get(cut..)
                .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe"))
        })
        .map_or(last, |cut| &last[..cut]);
    let folded = stem.to_ascii_lowercase();
    match folded.as_str() {
        name @ ("bash" | "zsh" | "fish") => Ok(name.to_string()),
        _ => bail!(
            "unrecognized shell '{stem}' from $SHELL; pass it explicitly: clauth completions install <bash|zsh|fish>"
        ),
    }
}

fn install_rc(shell: &str, script: &str, rc_file: &str) -> Result<()> {
    let home = home_dir()?;
    let path = script_path(&home, shell)?;
    let rc_path = home.join(rc_file);
    let source_line = format!("source \"{}\"", path.display());

    // Raw bytes: a file that does not decode must keep every byte it holds.
    // Only a missing file counts as empty. Read before writing the script, so
    // a refused install leaves the disk untouched.
    let existing = match fs::read(&rc_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e).with_context(|| format!("failed to read {}", rc_path.display())),
    };

    if let Some(dir) = path.parent() {
        crate::profile::mkdir_700(dir)?;
    }
    crate::profile::atomic_write_600(&path, script)
        .with_context(|| format!("failed to write {}", path.display()))?;

    let already = existing
        .split(|&b| b == b'\n')
        .any(|line| line.trim_ascii() == source_line.as_bytes());

    if !already {
        let mut new = existing;
        if !new.is_empty() && !new.ends_with(b"\n") {
            new.push(b'\n');
        }
        new.extend_from_slice(format!("\n# clauth completions\n{source_line}\n").as_bytes());
        fs::write(&rc_path, new)
            .with_context(|| format!("failed to update {}", rc_path.display()))?;
    }

    Ok(())
}

/// Env var: set to `1` to skip the first-launch completions auto-install
/// entirely (only `"1"` opts out, matching `CLAUTH_NO_UPDATE`).
const NO_COMPLETIONS_ENV: &str = "CLAUTH_NO_COMPLETIONS";

fn completions_opt_out() -> bool {
    std::env::var(NO_COMPLETIONS_ENV).as_deref() == Ok("1")
}

/// Outcome of asking the user whether to install completions.
enum Consent {
    /// Install — explicit yes, or the default-Yes empty answer.
    Yes,
    /// User declined — record it so we never ask again.
    No,
    /// Couldn't ask (not a TTY): skip WITHOUT recording, so the next
    /// interactive launch still gets to ask. Never edits an rc unattended.
    CannotAsk,
}

/// Parse a `[Y/n]` answer with a default-Yes policy: empty, `y`, or `yes`
/// (case-insensitive) install; anything else declines.
fn answer_is_yes(input: &str) -> bool {
    let a = input.trim();
    a.is_empty() || a.eq_ignore_ascii_case("y") || a.eq_ignore_ascii_case("yes")
}

/// Ask, on a TTY, before appending a completions `source` line to `~/{rc_name}`.
/// Returns `CannotAsk` (never `Yes`) when stdin/stdout isn't a terminal, so a
/// shell rc is never edited non-interactively.
fn ask_install_completions(rc_name: &str) -> Consent {
    use std::io::IsTerminal as _;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Consent::CannotAsk;
    }
    out!("clauth: install shell completions? appends a source line to ~/{rc_name} [Y/n] ");
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return Consent::CannotAsk;
    }
    if answer_is_yes(&line) {
        Consent::Yes
    } else {
        Consent::No
    }
}

pub(crate) fn auto_install_once() {
    if completions_opt_out() {
        return;
    }
    let Ok(home) = home_dir() else { return };
    let clauth_dir = home.join(".clauth");
    let sentinel = clauth_dir.join(".completions_installed");
    if sentinel.exists() {
        return;
    }

    let Ok(shell) = detect_shell() else {
        return;
    };

    // bash/zsh append a `source` line to a shell rc → require explicit consent.
    // fish writes only into its own completions dir (the conventional location),
    // so it installs without a prompt.
    let consent = match shell.as_str() {
        "bash" => ask_install_completions(".bashrc"),
        "zsh" => ask_install_completions(".zshrc"),
        _ => Consent::Yes,
    };

    if matches!(consent, Consent::CannotAsk) {
        return; // don't record the sentinel — re-prompt on the next interactive launch
    }

    let _ = crate::profile::mkdir_700(&clauth_dir);
    let _ = crate::profile::atomic_write_600(&sentinel, "");

    if matches!(consent, Consent::Yes)
        && let Err(e) = install(Some(&shell))
    {
        errln!("clauth: could not install completions: {e}");
        errln!("clauth: run `clauth completions install` later to retry");
    }
}

fn install_fish() -> Result<()> {
    let path = script_path(&home_dir()?, "fish")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, &*FISH).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
#[path = "../tests/inline/completions.rs"]
mod tests;
