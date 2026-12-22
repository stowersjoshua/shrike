#!/bin/sh
# Refuses git commands that skip the hooks. Reads the tool call as JSON from standard input.
# Plain sh on purpose: it runs before every command, also before xtask is built.
call=$(cat)
git='git[^|;&]*[[:space:]]'
skips="${git}(commit|push|merge|rebase|am|cherry-pick|revert|pull)[^|;&]*--no-verify"
short="${git}commit([[:space:]]+[^|;&]*)?[[:space:]]-[a-zA-Z]*n[a-zA-Z]*([[:space:]]|\\\\|\"|\$)"
path='core\.hooks[Pp]ath[= ]+[^.[:space:]]'
if printf '%s' "$call" | grep -Eq -e "$skips" -e "$short" -e "$path"; then
  echo "what: this command skips the git hooks" >&2
  echo "why:  they enforce the message format and the owner's sole authorship; land checks both again" >&2
  echo "fix:  run it without --no-verify and correct what the hook reports" >&2
  exit 2
fi
exit 0
