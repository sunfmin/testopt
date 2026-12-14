#!/bin/sh
# Checks release.sh without building or publishing (gate.sh runs it). `dry`
# refuses each desc a release refuses, naming the rule, and passes the repo's
# own; the formula says `# audience: agent` exactly when there is a skill, and
# a skill whose description does not begin "Use when" is refused. `cut`
# commits the version, pushes the tag to origin (a bare repo here) and is green
# only when the release run is green and the tap's formula is the version; cargo
# and gh are faked.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin" "$t/repo/packaging" "$t/repo/skills"
cp "$here/packaging/release.sh" "$t/repo/packaging/"
cp -R "$here/skills/testopt" "$t/repo/skills/"
cat >"$t/bin/cargo" <<'FAKE'
#!/bin/sh
case "$1" in
pkgid) echo "path+file://$PWD#$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)" ;;
update) sed -n 's/^version = \(.*\)$/version = \1/p' Cargo.toml | head -n1 >Cargo.lock ;;
esac
FAKE
# gh: the release run is $t/run ("<id> <status> <conclusion>"), the tap's
# formula $t/tap.rb.
cat >"$t/bin/gh" <<'FAKE'
#!/bin/sh
case "$1 $2" in
"run list") cat "$T/run" ;;
"run view") echo "the run's log" ;;
"api "*) base64 <"$T/tap.rb" ;;
esac
FAKE
chmod +x "$t/bin/cargo" "$t/bin/gh"
PATH="$t/bin:$PATH"
T=$t
export PATH T
fail() { echo "release-test: $*" >&2; exit 1; }
good=$(sed -n 's/^description = "\(.*\)"$/\1/p' "$here/Cargo.toml" | head -n1)
manifest() { printf '[package]\nname = "testopt"\nversion = "%s"\ndescription = "%s"\n' "$1" "$2" >"$t/repo/Cargo.toml"; }
cd "$t/repo"
manifest 0.1.0 "$good"
dry() { DIST="$t/dist" packaging/release.sh dry; }
dry >/dev/null 2>"$t/err" || fail "dry refuses the repo's own desc: $(cat "$t/err")"
[ "$(grep -c '^  # audience: agent$' "$t/dist/testopt.rb")" = 1 ] || fail "a formula with a skill lacks # audience: agent"
grep -q '^  # agent-when: Use when ' "$t/dist/testopt.rb" || fail "a formula with a skill lacks # agent-when"
grep -qx "  desc \"$good\"" "$t/dist/testopt.rb" || fail "the formula's desc is not Cargo.toml's"
long=$(printf 'x%.0s' $(seq 81))
for bad in "|empty" "$long|over Homebrew's 80" "testopt finds slow tests|tool's name" \
    "Finds the binary's slow tests|\"binary\"" "Parses a command and runs it|\"parses a command\"" \
    "Finds slow tests.|period" "The x binary: parses a command|\"binary\""; do
    manifest 0.1.0 "${bad%%|*}"
    if dry >/dev/null 2>"$t/err"; then fail "dry takes the desc \"${bad%%|*}\""; fi
    grep -q "${bad#*|}" "$t/err" || fail "dry refuses \"${bad%%|*}\" without naming the rule: $(cat "$t/err")"
done
manifest 0.1.0 "$good"
sed -i.bak 's/^description: Use when/description: For/' skills/testopt/SKILL.md
if dry >/dev/null 2>"$t/err"; then fail "dry takes a skill whose description does not begin \"Use when\""; fi
rm -r skills
dry >/dev/null
! grep -q '# audience: agent\|# agent-when' "$t/dist/testopt.rb" || fail "a formula without a skill says it is for agents"
cp -R "$here/skills" .

# cut
git init --quiet --bare "$t/origin.git"
git init --quiet .
echo "version = \"0.1.0\"" >Cargo.lock
git -c user.name=t -c user.email=t@t add -A
git -c user.name=t -c user.email=t@t commit --quiet -m base
git remote add origin "$t/origin.git"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t RELEASE_POLL=0
printf '  version "1.2.3"\n' >"$t/tap.rb"
echo "7 completed success" >"$t/run"
packaging/release.sh cut v1.2.3 >"$t/out" 2>&1 || fail "a green cut is red: $(cat "$t/out")"
grep -qx 'version = "1.2.3"' Cargo.toml || fail "the cut did not set the version"
git diff --quiet HEAD || fail "the cut left its version uncommitted"
[ "$(git -C "$t/origin.git" rev-parse v1.2.3)" = "$(git rev-parse HEAD)" ] || fail "origin's v1.2.3 is not the cut's commit"
echo "8 completed failure" >"$t/run"
if packaging/release.sh cut v1.2.4 >"$t/out" 2>&1; then fail "a cut whose release run failed is green"; fi
grep -q "run 8 of v1.2.4 ended 'completed failure'" "$t/out" || fail "a failed run's cut does not say so: $(cat "$t/out")"
echo "9 completed success" >"$t/run"
if packaging/release.sh cut v1.2.5 >"$t/out" 2>&1; then fail "a cut the tap does not have is green"; fi
grep -q "is not 1.2.5" "$t/out" || fail "a stale tap's cut does not say so: $(cat "$t/out")"
echo "10 in_progress " >"$t/run"
if RELEASE_WAIT_LIMIT=0 packaging/release.sh cut v1.2.6 >"$t/out" 2>&1; then fail "a cut whose run never ends is green"; fi
for bad in v1.2 1.2.3 "v1.2.3;x"; do
    if packaging/release.sh cut "$bad" >/dev/null 2>&1; then fail "cut takes the tag \"$bad\""; fi
done
echo "release-test: ok"
