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
# gh, as GitHub answers for this repository and the tap. The tag's release run
# (id $T/id) shows only once origin has the tag; its attempts are the lines of
# $T/attempts (lost: never given a runner; queued: not given one yet; unseen:
# queued, and `run view` fails; cancelled: by a person, while queued; failure:
# its build failed; success; running), the current one the line numbered $T/n,
# which `run rerun` moves on, and the clock $T/clock by 900s, GitHub's time to
# give up on a runner. $T/released makes the release v<version> published; the
# tap's formula is $T/tap.rb. Every call is logged to $T/calls; with $T/down every call fails.
cat >"$t/bin/gh" <<'FAKE'
#!/bin/sh
echo "gh $*" >>"$T/calls"
[ ! -e "$T/down" ] || { echo "gh: no network" >&2; exit 1; }
attempt() { sed -n "$(cat "$T/n")p" "$T/attempts"; }
case "$1 $2" in
"run list")
    tag=$(echo "$*" | sed -n 's/.*--branch \([^ ]*\).*/\1/p')
    if git -C "$T/origin.git" rev-parse -q --verify "refs/tags/$tag" >/dev/null; then cat "$T/id"; fi
    ;;
"run view")
    case "$*" in
    *--log-failed*) echo "the run's log" ;;
    *) case "$(attempt)" in
        lost | failure) echo "completed failure" ;;
        success) echo "completed success" ;;
        cancelled) echo "completed cancelled" ;;
        queued) echo "queued " ;;
        unseen) exit 1 ;;
        *) echo "in_progress " ;;
        esac ;;
    esac
    ;;
"run rerun")
    echo $(($(cat "$T/n") + 1)) >"$T/n"
    echo $(($(cat "$T/clock") + 900)) >"$T/clock"
    ;;
"run cancel") ;;
"release view") [ -e "$T/released" ] && echo false || exit 1 ;;
"api "*/jobs)
    case "$(attempt)" in
    lost | queued | unseen | cancelled) echo "901 0 0" ;;
    *) echo "901 7 4" ;;
    esac
    ;;
"api "*/annotations) [ "$(attempt)" = lost ] && echo "release: failure: The job was not acquired by Runner of type hosted" ;;
"api "*) base64 <"$T/tap.rb" ;;
esac
FAKE
# date, for release.sh's `date +%s`: a wait's limit passes with no waiting.
cat >"$t/bin/date" <<'FAKE'
#!/bin/sh
cat "$T/clock"
FAKE
echo 1000 >"$t/clock"
chmod +x "$t/bin/cargo" "$t/bin/gh" "$t/bin/date"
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

# cut: prepare (factorium's steps) commits the version and asks nothing of
# GitHub; push (factorium's wait) pushes the tag and waits for its run.
git init --quiet --bare "$t/origin.git"
git init --quiet .
echo "version = \"0.1.0\"" >Cargo.lock
git -c user.name=t -c user.email=t@t add -A
git -c user.name=t -c user.email=t@t commit --quiet -m base
git remote add origin "$t/origin.git"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t RELEASE_POLL=0
tagged() { git -C "$t/origin.git" rev-parse -q --verify "refs/tags/$1" >/dev/null; }
# run <id> <attempt>...: the release run the next tag starts.
run() { echo "$1" >"$t/id"; shift; printf '%s\n' "$@" >"$t/attempts"; echo 1 >"$t/n"; rm -f "$t/released" "$t/calls"; }
cut() { packaging/release.sh cut "$1" >"$t/out" 2>&1; }
# cut_exits <status> <tag>: 75 asks factorium for the cut again, later.
cut_exits() {
    code=0
    cut "$2" || code=$?
    [ "$code" = "$1" ] || fail "the cut of $2 exits $code, not $1: $(cat "$t/out")"
}

touch "$t/down"
packaging/release.sh prepare v1.2.2 >"$t/out" 2>&1 || fail "prepare needs GitHub: $(cat "$t/out")"
grep -qx 'version = "1.2.2"' Cargo.toml || fail "prepare did not set the version"
git diff --quiet HEAD || fail "prepare left its version uncommitted"
! tagged v1.2.2 || fail "prepare pushed the tag"
! [ -e "$t/calls" ] || fail "prepare called gh: $(cat "$t/calls")"
rm "$t/down"

printf '  version "1.2.3"\n' >"$t/tap.rb"
run 7 success
cut v1.2.3 || fail "a green cut is red: $(cat "$t/out")"
[ "$(git -C "$t/origin.git" rev-parse v1.2.3)" = "$(git rev-parse HEAD)" ] || fail "origin's v1.2.3 is not the cut's commit"

# A run GitHub never gave a runner is run again, and the cut is green once
# that one is.
printf '  version "1.2.4"\n' >"$t/tap.rb"
run 8 lost success
cut v1.2.4 || fail "a cut whose lost run is green once run again is red: $(cat "$t/out")"
grep -qx "gh run rerun 8 -R sunfmin/testopt" "$t/calls" || fail "the lost run was not run again: $(cat "$t/calls")"
grep -q "never given a runner: running it again" "$t/out" || fail "the cut does not say it runs a lost run again: $(cat "$t/out")"
grep -q "not acquired by Runner" "$t/out" || fail "the cut does not print a lost run's annotations: $(cat "$t/out")"
tagged v1.2.4 || fail "a green cut's tag is gone"

# A run whose build failed is not run again: the cut is red, its tag gone.
run 9 failure
cut_exits 1 v1.2.5
grep -q "run 9 of v1.2.5 ended 'completed failure'" "$t/out" || fail "a failed run's cut does not say so: $(cat "$t/out")"
grep -q "the run's log" "$t/out" || fail "a failed run's cut does not print its log"
! grep -q "run rerun" "$t/calls" || fail "a run whose build failed was run again"
! tagged v1.2.5 || fail "a failed cut left its tag on origin"
grep -q "took back the tag v1.2.5" "$t/out" || fail "a failed cut does not say it took its tag back: $(cat "$t/out")"

# Every run lost until the limit: GitHub had no room (75), the tag gone.
run 10 lost lost lost lost success
cut_exits 75 v1.2.6
[ "$(grep -c "run rerun 10" "$t/calls")" = 3 ] || fail "lost runs were not run again until the limit: $(cat "$t/calls")"
grep -q "GitHub gave no runner to run 10" "$t/out" || fail "a cut lost past its limit does not say so: $(cat "$t/out")"
! tagged v1.2.6 || fail "a cut lost past its limit left its tag"

# A run that goes on past the limit is cancelled, and its tag taken back: 75
# only for one still without a runner, whatever runs were lost before it.
for case in "1 running" "75 queued" "1 lost running" "75 lost queued" "1 unseen"; do
    # shellcheck disable=SC2086
    run 11 ${case#* }
    (RELEASE_WAIT_LIMIT=$(($(wc -l <"$t/attempts") * 900 - 900)) cut_exits "${case%% *}" v1.2.7)
    grep -qx "gh run cancel 11 -R sunfmin/testopt" "$t/calls" || fail "a run past the limit ($case) was not cancelled: $(cat "$t/calls")"
    ! tagged v1.2.7 || fail "a cut past its limit ($case) left its tag"
done

# A run that failed once it had a runner, and one a person cancelled before
# it had, are no lack of room, at the limit too.
for ends in "lost failure" "cancelled" "lost cancelled"; do
    # shellcheck disable=SC2086
    run 14 $ends
    (RELEASE_WAIT_LIMIT=900 cut_exits 1 v1.3.0)
    ! tagged v1.3.0 || fail "a cut that ended '$ends' left its tag"
done

# Without its tag taken back, a cut cannot be tried again: not 75.
run 15 queued
printf '#!/bin/sh\n[ -n "${3##0000000*}" ]\n' >"$t/origin.git/hooks/update"
chmod +x "$t/origin.git/hooks/update"
(RELEASE_WAIT_LIMIT=0 cut_exits 1 v1.3.1)
rm "$t/origin.git/hooks/update"
grep -q "could not take back origin's v1.3.1" "$t/out" || fail "a cut that left its tag does not say so: $(cat "$t/out")"
run 16 queued
(RELEASE_WAIT_LIMIT=0 cut_exits 1 v1.3.1)
tagged v1.3.1 || fail "a cut took back a tag it did not push"

# Green, and the tap is not the version: red. Its release is published, so
# the tag stays, and the cut says so.
printf '  version "1.2.7"\n' >"$t/tap.rb"
run 12 success
touch "$t/released"
if cut v1.2.8; then fail "a cut the tap does not have is green"; fi
grep -q "is not 1.2.8" "$t/out" || fail "a stale tap's cut does not say so: $(cat "$t/out")"
tagged v1.2.8 || fail "a cut whose release is published took its tag back"
grep -q "keeps the tag v1.2.8" "$t/out" || fail "a cut that keeps its tag does not say so: $(cat "$t/out")"

# TERM while its run goes on: the run and its tag are left, for factorium to
# wait for.
run 13 running
RELEASE_POLL=1 packaging/release.sh cut v1.2.9 >"$t/out" 2>&1 &
pid=$!
for _ in $(seq 100); do grep -q "gh run view 13" "$t/calls" 2>/dev/null && break; sleep 0.1; done
kill -TERM "$pid"
if wait "$pid"; then fail "a cut ended by TERM is green"; fi
grep -q "left to its run, with its tag" "$t/out" || fail "a cut ended by TERM does not say it leaves its run: $(cat "$t/out")"
tagged v1.2.9 || fail "a cut ended by TERM while its run goes on took its tag back"
! grep -q "run cancel" "$t/calls" || fail "a cut ended by TERM cancelled its run"

# push refuses a tag on origin at another commit, and leaves it.
git commit --quiet --allow-empty -m more
if packaging/release.sh push v1.2.9 >"$t/out" 2>&1; then fail "push takes a tag on another commit"; fi
grep -q "origin's v1.2.9 is on" "$t/out" || fail "push does not name the tag on another commit: $(cat "$t/out")"
tagged v1.2.9 || fail "push took back a tag it did not push"
for bad in v1.2 1.2.3 "v1.2.3;x"; do
    if packaging/release.sh cut "$bad" >/dev/null 2>&1; then fail "cut takes the tag \"$bad\""; fi
done
echo "release-test: ok"
