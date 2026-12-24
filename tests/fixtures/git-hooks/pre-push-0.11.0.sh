#!/bin/sh
# Written by `oncebitten setup`: checks what this push sends. Delete this file to stop it.
exe='/tmp/obdd/bin/oncebitten' needs='0.11.0'
say() { printf '%s\n' "$*" >&2; }
folder() { (CDPATH= cd "$(dirname "$1")" && { pwd -W 2>/dev/null || pwd; }); }
quoted() { folder "$1" | sed "s/'/$2/g"; }
found=$(command -v oncebitten) || found=$exe
if [ -x "$found" ]; then
    "$found" gate pre-push --git-hook "$1" --help >/dev/null 2>&1 && exec "$found" gate pre-push --git-hook "$1"
    version=$("$found" --version 2>/dev/null)
    say "push refused: $(folder "$found")/$(basename "$found") is ${version:-an oncebitten that does not start}, and this hook needs $needs or later, so nothing checked this push."
    if [ "$(head -c 2 "$found")" = '#!' ] && grep -q node "$found"; then
        say "To replace it, run: npm install -g oncebitten@latest"
        exit 1
    fi
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) say "To replace it, run in PowerShell: \$env:ONCEBITTEN_INSTALL_DIR='$(quoted "$found" "''")'; irm https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.ps1 | iex" ;;
        *) say "To replace it, run: curl -fsSL https://raw.githubusercontent.com/bcmyguest/oncebitten/main/install.sh | ONCEBITTEN_INSTALL_DIR='$(quoted "$found" "'\\\\''")' sh" ;;
    esac
    exit 1
fi
say 'push refused: oncebitten is no longer installed, so nothing checked this push. Install it again: https://oncebitten.dev/docs/install/'
say "To push without the check, remove this hook: rm '$(quoted "$0" "'\\\\''")/$(basename "$0")'"
exit 1
