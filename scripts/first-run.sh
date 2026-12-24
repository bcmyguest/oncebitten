#!/usr/bin/env bash
# Walks a stranger's first run on a clean machine and prints the time of each
# step: install, setup, draft a rule, accept it, break it, see it blocked, then
# uninstall in both orders and push again.
#
#   scripts/first-run.sh <dir>             runs itself in a fresh ubuntu:24.04 container
#   scripts/first-run.sh --inside <dir>    the walk itself, inside that container
#
# <dir> holds oncebitten-<target>.tar.gz and its .sha256, as build.yml makes
# them. The container has git and curl, and no Docker, OpenShell or model.
set -euo pipefail

usage="usage: first-run.sh [--inside] <dir>"
root="$(cd "$(dirname "$0")/.." && pwd)"

if [ "${1:?$usage}" != --inside ]; then
    art="$(cd "$1" && pwd)"
    exec docker run --rm -v "$art:/art:ro" -v "$root:/first-run:ro" ubuntu:24.04 bash -c '
            apt-get update -qq && apt-get install -qq -y git curl ca-certificates >/dev/null 2>&1
            exec bash /first-run/scripts/first-run.sh --inside /art'
fi

art="$(cd "${2:?$usage}" && pwd)"
work="$(mktemp -d)"
sentence="Never use datetime.utcnow(), use datetime.now(UTC)"
times=""

fail() {
    printf '\n%s' "$times"
    echo "FAIL: $*" >&2
    exit 1
}

now_ms() {
    echo $((${EPOCHREALTIME/[.,]/} / 1000))
}

# Runs one step, shows its output, keeps it in $out and records its time.
step() {
    local name="$1" want="$2" begin code=0
    shift 2
    echo "--- $name"
    begin="$(now_ms)"
    out="$("$@" 2>&1)" || code=$?
    times+="$(printf '%6d ms  %s' $(($(now_ms) - begin)) "$name")"$'\n'
    printf '%s\n' "$out"
    [ "$code" = "$want" ] || fail "$name: exit $code, want $want"
}

shows() {
    [[ "$out" == *"$1"* ]] || fail "the output lacks: $1"
}

save() {
    git add -A
    git commit -q -m "$1"
}

for tool in docker openshell claude prek pre-commit uvx; do
    ! command -v "$tool" >/dev/null || fail "$tool is on this machine: not a clean one"
done

export HOME="$work/home"
export PATH="$HOME/.local/bin:$PATH"
mkdir -p "$HOME/.claude" "$work/project" "$work/releases/latest"
ln -s "$art" "$work/releases/latest/download"
git config --global user.email first-run@example.invalid
git config --global user.name first-run
git config --global init.defaultBranch main

git init -q --bare "$work/remote.git"
cd "$work/project"
git init -q
git remote add origin "$work/remote.git"
printf 'from datetime import datetime\n\ncreated = datetime.utcnow()\n' >app.py
save init
git push -q origin main

started="$(now_ms)"
step "install" 0 env ONCEBITTEN_RELEASE_URL="file://$work/releases" sh "$root/install.sh"
step "setup" 0 oncebitten setup --yes
[ -z "$(git status --porcelain)" ] || fail "setup shows in git status"
shows "app.py:3: datetime.utcnow()"
shows "next: tell your agent one rule in one sentence: \"$sentence\""
grep -q "post-edit" "$HOME/.claude/settings.json" || fail "setup installed no post-edit hook"

step "draft a rule" 0 oncebitten draft code "$sentence" --id no-utcnow --lang python \
    --pattern 'datetime.utcnow()' --pattern 'datetime.datetime.utcnow()' \
    --bad 'created = datetime.utcnow()' --fixed 'created = datetime.now(UTC)'
accept="$(sed -n 's/^ *\(oncebitten proposals accept .*\)/\1/p' <<<"$out" | head -1)"
[ -n "$accept" ] || fail "draft printed no accept command"

step "accept without a person: refused" 2 bash -c "$accept </dev/null"
# script(1) gives the command a terminal, as a person's own shell does.
step "accept as a person" 0 script -qec "$accept" /dev/null

printf 'from datetime import UTC, datetime\n\nupdated = datetime.now(UTC)\n' >fixed.py
save "the fixed way"
step "push the fixed way" 0 git push origin main

printf 'from datetime import datetime\n\ndeleted = datetime.utcnow()\n' >mistake.py
printf 'import datetime\n\ndeleted = datetime.datetime.utcnow()\n' >qualified.py
edit="{\"session_id\":\"s\",\"cwd\":\"$PWD\",\"hook_event_name\":\"PostToolUse\",\"tool_name\":\"Write\",\"tool_input\":{\"file_path\":\"$PWD/mistake.py\"},\"tool_response\":{}}"
step "make the mistake: the agent is told" 0 oncebitten post-edit --host claude <<<"$edit"
shows "mistake.py:3"
shows "$sentence"

save "the mistake"
step "push the mistake: refused" 1 git push origin main
shows "no-utcnow: mistake.py:3"
shows "no-utcnow: qualified.py:3"
[ "$(git ls-remote origin refs/heads/main | cut -f1)" = "$(git rev-parse HEAD~1)" ] || fail "the mistake reached the remote"

walked=$(($(now_ms) - started))

gone() {
    rm "$HOME/.local/bin/oncebitten" "$HOME/.local/bin/oncebitten-checker"
    hash -r
}
back() { ONCEBITTEN_RELEASE_URL="file://$work/releases" sh "$root/install.sh" >/dev/null; }

gone
step "package removed first: the push says why" 1 git push origin main
shows "oncebitten is no longer installed"
unhook="$(sed -n "s/.*remove this hook: \(rm .*\)/\1/p" <<<"$out")"
[ -n "$unhook" ] || fail "the push named no command"
step "remove that hook without oncebitten" 0 sh -c "$unhook"
step "push again" 0 git push origin main
back
step "undo the rest" 0 oncebitten setup --remove --yes
! grep -q oncebitten "$HOME/.claude/settings.json" || fail "an agent hook is left"
[ -f .oncebitten/rules.local/no-utcnow/rule.toml ] || fail "the rule is gone"
step "undo twice" 0 oncebitten setup --remove --yes
shows "nothing to remove"

# With a hook runner and a hook the person already had.
apt-get install -qq -y pre-commit >/dev/null 2>&1 || fail "cannot install pre-commit"
git init -q "$work/second"
cd "$work/second"
git init -q --bare "$work/second.git"
git remote add origin "$work/second.git"
printf '#!/bin/sh\ncat >/dev/null\necho my own hook\n' >.git/hooks/pre-push
chmod +x .git/hooks/pre-push
cp .git/hooks/pre-push "$work/own-hook"
echo a >a && save init
step "setup beside your own hook: left alone" 0 oncebitten setup --yes
shows "add this line to"
[ -z "$(git status --porcelain)" ] || fail "setup shows in git status"
# --share names the tag of this version, which only a release makes: this
# checkout stands in for the repository on GitHub.
git init -q "$work/hub"
mkdir "$work/hub/packaging"
cp "$root/.pre-commit-hooks.yaml" "$work/hub/"
cp -r "$root/packaging/git" "$work/hub/packaging/"
version="$(oncebitten --version)"
(cd "$work/hub" && save hub && git tag "v${version##* }")
git config --global "url.file://$work/hub.insteadOf" https://github.com/bcmyguest/oncebitten

step "share the gate beside your own hook" 0 oncebitten setup --yes --share
save "add the gate"
step "push: both run" 0 git push origin main
shows "my own hook"
shows "oncebitten gate"
step "undo setup" 0 oncebitten setup --remove --yes
shows "setup --remove --purge"
[ -f "$HOME/.local/share/oncebitten/events.db" ] || fail "the records are gone without --purge"
step "delete the records" 0 oncebitten setup --remove --purge --yes
[ ! -e "$HOME/.local/share/oncebitten/events.db" ] || fail "the records are left"
programs="$(sed -n "s/^  the programs: //p" <<<"$out")"
step "remove the programs with the printed command" 0 sh -c "$programs"
[ ! -e "$HOME/.local/bin/oncebitten" ] && [ ! -e "$HOME/.local/bin/oncebitten-checker" ] || fail "a program is left"
hash -r
save "remove the gate"
step "push without oncebitten" 0 git push origin main
shows "my own hook"
cmp .git/hooks/pre-push "$work/own-hook" || fail "the earlier hook changed"

printf '\nfirst run passed in %d ms, without the time a person takes to read and type\n%s' \
    "$walked" "$times"
