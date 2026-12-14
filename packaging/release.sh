#!/bin/sh
# What a release is made of, one step per subcommand, so the workflow
# (.github/workflows/release.yml) and a human at a terminal run the same thing.
#
#   release.sh version          the version Cargo builds
#   release.sh check <tag>      fail unless <tag> is v<version>
#   release.sh build            both macOS binaries, Apple Silicon and Intel,
#                               on rustup's stable toolchain
#   release.sh package          what was built, checked, to
#                               dist/testopt-<version>-macos-<arch>.tar.gz, with
#                               dist/SHA256SUMS and the formula dist/testopt.rb
#   release.sh formula          the Homebrew formula for the archives in dist/
#   release.sh dry              the formula with no archives (zero sha256s) to
#                               dist/testopt.rb, checked: refuses what a release
#                               would refuse, builds and publishes nothing
#   release.sh release          what is in dist/ to this repository's release
#                               v<version>, which the formula downloads from
#   release.sh tap              dist/testopt.rb to the tap, as Formula/testopt.rb
#   release.sh publish          release, then tap
#   release.sh cut <tag>        what factorium's cut runs (factorium.toml):
#                               <tag>'s version committed to Cargo.toml, the
#                               tag pushed, which runs the release workflow;
#                               waits for that run, then checks the tap has it
#
# The formula's desc is Cargo.toml's description, its one home. A release
# refuses one that is empty, over 80 characters (Homebrew's cap), starts with
# the tool's name, says "binary" or "parses a command", or ends with a period.
# With skills/testopt/SKILL.md the formula says it is made for agents:
# `# audience: agent`, and `# agent-when: ` with the skill's description, which
# must begin "Use when".
#
# A release by hand is `check`, `build`, `package`, `publish`, at the tag's
# commit, from a shell where `gh` and `git` may write this repository and the
# tap. Each step can run again: a publish that failed half way is run again.
#
# DIST names another directory than dist/; CARGO_TARGET_DIR is where `build`
# put the binaries, as for cargo.
set -eu
cd "$(dirname "$0")/.."

NAME=testopt
REPO=sunfmin/testopt
TAP=sunfmin/homebrew-tap
ARCHES="arm64 x86_64"
DIST=${DIST:-dist}
TARGET_DIR=${CARGO_TARGET_DIR:-target}

version() {
    cargo pkgid -p "$NAME" | sed 's/.*[#@]//'
}

# The Rust target that builds for an arch.
target() {
    case "$1" in
    arm64) echo aarch64-apple-darwin ;;
    *) echo "$1-apple-darwin" ;;
    esac
}

archive() {
    echo "$NAME-$(version)-macos-$1.tar.gz"
}

sha() {
    shasum -a 256 "$1" | cut -d' ' -f1
}

# Fails, naming the step to run first, unless every archive is in dist/.
packaged() {
    for arch in $ARCHES; do
        [ -f "$DIST/$(archive "$arch")" ] || {
            echo "release: $DIST/$(archive "$arch") is missing: package it first (packaging/release.sh build, then package)" >&2
            exit 1
        }
    done
}

# Cargo.toml's description: the formula's desc.
description() {
    sed -n 's/^description = "\(.*\)"$/\1/p' Cargo.toml | head -n1
}

# Fails, naming the rule, unless the desc is one Homebrew lists well.
check_desc() {
    d=$(description)
    why=
    lower=$(printf '%s' "$d" | tr '[:upper:]' '[:lower:]')
    if [ -z "$d" ]; then
        why="it is empty"
    elif [ "${#d}" -gt 80 ]; then
        why="it is ${#d} characters, over Homebrew's 80"
    else
        case "$lower" in
        "$NAME"*) why="it starts with the tool's name" ;;
        *binary*) why="it says \"binary\"" ;;
        *"parses a command"*) why="it says \"parses a command\"" ;;
        *.) why="it ends with a period" ;;
        esac
    fi
    [ -z "$why" ] && return
    echo "release: Cargo.toml's description \"$d\" cannot be the formula's desc: $why. Say in one English sentence what the tool does, at most 80 characters, not starting with its name, without \"binary\" or \"parses a command\", no period at the end" >&2
    exit 1
}

SKILL=skills/$NAME/SKILL.md

# The skill's description, on one line; empty without a skill.
skill_when() {
    [ -f "$SKILL" ] || return 0
    sed -n '/^---$/,/^---$/s/^description: *//p' "$SKILL" | head -n1
}

# Fails unless a skill, when there is one, says when to use the tool.
check_skill() {
    [ -f "$SKILL" ] || return 0
    case "$(skill_when)" in
    "Use when"*) ;;
    *)
        echo "release: $SKILL's description must begin \"Use when\": it is the formula's agent-when line" >&2
        exit 1
        ;;
    esac
}

# The formula, for archives of these sha256s (Apple Silicon, then Intel).
formula() {
    check_desc
    check_skill
    base=https://github.com/$REPO/releases/download/v$(version)
    echo "class Testopt < Formula"
    if [ -f "$SKILL" ]; then
        echo "  # audience: agent"
        echo "  # agent-when: $(skill_when)"
    fi
    cat <<FORMULA
  desc "$(description)"
  homepage "https://github.com/$REPO"
  version "$(version)"

  depends_on :macos

  on_arm do
    url "$base/$(archive arm64)"
    sha256 "$1"
  end
  on_intel do
    url "$base/$(archive x86_64)"
    sha256 "$2"
  end

  def install
    bin.install "testopt"
  end

  def caveats
    <<~EOS
      testopt drives the target workspace's own cargo. Every command needs
      cargo-nextest; covers and check also need cargo-llvm-cov and llvm-tools:
        cargo install cargo-nextest --locked
        cargo install cargo-llvm-cov --version 0.9.1 --locked
        rustup component add llvm-tools
      --tmux needs tmux.
    EOS
  end

  test do
    assert_equal "testopt #{version}", shell_output("#{bin}/testopt --version").strip
  end
end
FORMULA
}

case "${1:-}" in
version)
    version
    ;;
check)
    tag=${2:?usage: release.sh check <tag>}
    if [ "$tag" != "v$(version)" ]; then
        echo "release: the tag $tag is not v$(version), the version in Cargo.toml: set the version there, or tag v$(version)" >&2
        exit 1
    fi
    ;;
build)
    # The toolchain's own bin goes first on PATH. A `cargo` that is ahead of
    # rustup's there (Homebrew's) has no Intel target, and `rustup run stable
    # cargo` is not enough: the cargo it starts still finds the `rustc` that
    # is first on PATH. RUSTUP_TOOLCHAIN would override stable: the gate's
    # nightly is not what a release is built with.
    unset RUSTUP_TOOLCHAIN
    targets=$(for arch in $ARCHES; do target "$arch"; done)
    rustup=$(PATH="$PATH:$HOME/.cargo/bin" command -v rustup) || rustup=
    stable=$([ -n "$rustup" ] && "$rustup" which --toolchain stable cargo 2>/dev/null) || stable=
    installed=$([ -n "$stable" ] && "$rustup" target list --installed --toolchain stable) || installed=
    for target in $targets; do
        echo "$installed" | grep -qx "$target" && continue
        # shellcheck disable=SC2086
        cat >&2 <<EOF
release: build needs rustup's stable toolchain with the target $target, and ${rustup:+that is not installed}${rustup:-no rustup is installed (https://rustup.rs)}. With rustup, get it with:
    rustup toolchain install stable --profile minimal --target $(echo $targets | tr " " ,)
EOF
        exit 1
    done
    PATH="$(dirname "$stable"):$PATH"
    export PATH
    for target in $targets; do
        cargo build --release --locked -p "$NAME" --target "$target"
    done
    ;;
package)
    for arch in $ARCHES; do
        built=$TARGET_DIR/$(target "$arch")/release/$NAME
        [ -f "$built" ] || {
            echo "release: $built is missing: build it first (packaging/release.sh build)" >&2
            exit 1
        }
    done
    for arch in $ARCHES; do
        built=$TARGET_DIR/$(target "$arch")/release/$NAME
        # Each is the arch it is packaged as, and `testopt --version` says the
        # release. A binary this machine cannot run (Intel, with no Rosetta)
        # is only checked for its arch.
        lipo -archs "$built" | grep -qx "$arch" || {
            echo "release: $built is not an $arch binary: build it again (packaging/release.sh build)" >&2
            exit 1
        }
        if arch "-$arch" /usr/bin/true 2>/dev/null; then
            said=$(arch "-$arch" "$built" --version)
            if [ "$said" != "$NAME $(version)" ]; then
                echo "release: $built --version says '$said', not '$NAME $(version)': build it at the commit tagged v$(version), with no changes" >&2
                exit 1
            fi
        else
            echo "release: this machine cannot run $arch: its --version was not checked" >&2
        fi
    done
    mkdir -p "$DIST"
    for arch in $ARCHES; do
        built=$TARGET_DIR/$(target "$arch")/release/$NAME
        tar -czf "$DIST/$(archive "$arch")" -C "$(dirname "$built")" "$NAME"
        echo "$DIST/$(archive "$arch")"
    done
    (cd "$DIST" && for arch in $ARCHES; do shasum -a 256 "$(archive "$arch")"; done) > "$DIST/SHA256SUMS"
    formula "$(sha "$DIST/$(archive arm64)")" "$(sha "$DIST/$(archive x86_64)")" > "$DIST/$NAME.rb"
    ruby -c "$DIST/$NAME.rb" >/dev/null
    echo "$DIST/SHA256SUMS"
    echo "$DIST/$NAME.rb"
    ;;
formula)
    packaged
    formula "$(sha "$DIST/$(archive arm64)")" "$(sha "$DIST/$(archive x86_64)")"
    ;;
dry)
    zero=0000000000000000000000000000000000000000000000000000000000000000
    mkdir -p "$DIST"
    formula $zero $zero > "$DIST/$NAME.rb"
    ruby -c "$DIST/$NAME.rb" >/dev/null
    echo "$DIST/$NAME.rb"
    ;;
release)
    packaged
    for file in SHA256SUMS "$NAME.rb"; do
        [ -f "$DIST/$file" ] || {
            echo "release: $DIST/$file is missing: package it first (packaging/release.sh package)" >&2
            exit 1
        }
    done
    files="$DIST/SHA256SUMS $DIST/$NAME.rb"
    for arch in $ARCHES; do
        files="$files $DIST/$(archive "$arch")"
    done
    # A release that is there already takes the files again.
    if gh release view "v$(version)" -R "$REPO" >/dev/null 2>&1; then
        # shellcheck disable=SC2086
        gh release upload "v$(version)" -R "$REPO" --clobber $files
    else
        # shellcheck disable=SC2086
        gh release create "v$(version)" -R "$REPO" --verify-tag --title "$NAME $(version)" \
            --generate-notes $files
    fi
    ;;
tap)
    formula=$DIST/$NAME.rb
    [ -f "$formula" ] || {
        echo "release: $formula is missing: package it first (packaging/release.sh build, then package)" >&2
        exit 1
    }
    tap=$(mktemp -d)
    trap 'rm -rf "$tap"' EXIT
    # CI pushes with an SSH deploy key (HOMEBREW_TAP_SSH_KEY, a key file),
    # because its own repository token cannot write another repository; a
    # person at a terminal sets none and pushes over HTTPS with gh's auth.
    if [ -n "${HOMEBREW_TAP_SSH_KEY:-}" ]; then
        GIT_SSH_COMMAND="ssh -i $HOMEBREW_TAP_SSH_KEY -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new"
        export GIT_SSH_COMMAND
        git clone --quiet --depth 1 "git@github.com:$TAP.git" "$tap"
    else
        gh repo clone "$TAP" "$tap" -- --quiet --depth 1
    fi
    mkdir -p "$tap/Formula"
    cp "$formula" "$tap/Formula/$NAME.rb"
    git -C "$tap" add "Formula/$NAME.rb"
    if git -C "$tap" diff --cached --quiet; then
        echo "release: the tap's formula is $NAME $(version) already"
    else
        git -C "$tap" commit --quiet -m "$NAME $(version)"
        git -C "$tap" push --quiet origin HEAD
    fi
    ;;
publish)
    "$0" release
    "$0" tap
    ;;
cut)
    tag=${2:?usage: release.sh cut <tag>}
    echo "$tag" | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+' || {
        echo "release: the tag \"$tag\" is not v<major>.<minor>.<patch>" >&2
        exit 1
    }
    started=$(date +%s)
    # Room for a release run (about 70s on 2026-11-16) and a queue for a runner.
    limit=${RELEASE_WAIT_LIMIT:-1500}
    # What the release workflow would refuse, refused before anything is pushed.
    dist=$(mktemp -d)
    trap 'rm -rf "$dist"' EXIT
    DIST=$dist "$0" dry >/dev/null
    # The version is committed, so the tag's commit builds at it.
    want=${tag#v}
    sed -i.bak "1,/^version = /s/^version = .*/version = \"$want\"/" Cargo.toml && rm Cargo.toml.bak
    cargo update -w --offline --quiet
    if ! git diff --quiet -- Cargo.toml Cargo.lock; then
        git commit --quiet -m "$NAME $want" -- Cargo.toml Cargo.lock
    fi
    "$0" check "$tag"
    # The tag runs the release workflow, which builds, releases and taps.
    git push --quiet origin "HEAD:refs/tags/$tag"
    run=
    while :; do
        state=$(gh run list -R "$REPO" --workflow release.yml --branch "$tag" --limit 1 \
            --json databaseId,status,conclusion --jq '.[] | "\(.databaseId) \(.status) \(.conclusion)"') ||
            state=
        run=${state%% *}
        case "$state" in
        *" completed success") break ;;
        *" completed "*)
            echo "release: the release run $run of $tag ended '${state#* }': gh run view $run -R $REPO --log-failed" >&2
            gh run view "$run" -R "$REPO" --log-failed >&2 || true
            exit 1
            ;;
        esac
        [ $(($(date +%s) - started)) -lt "$limit" ] || {
            echo "release: the release run of $tag is not done after ${limit}s (${state:-not started}): gh run list -R $REPO --workflow release.yml" >&2
            exit 1
        }
        sleep "${RELEASE_POLL:-15}"
    done
    tapped=$(gh api "repos/$TAP/contents/Formula/$NAME.rb" --jq .content | base64 -d) || tapped=
    printf '%s\n' "$tapped" | grep -qx "  version \"$want\"" || {
        echo "release: the release run $run is green, and the tap's Formula/$NAME.rb is not $want" >&2
        exit 1
    }
    echo "release: $NAME $tag is published ($(($(date +%s) - started))s)"
    ;;
*)
    sed -n '2,39p' "$0" >&2
    exit 2
    ;;
esac
