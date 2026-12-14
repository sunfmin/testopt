#!/bin/sh
# The fast gate (factorium.toml): fmt, clippy, the release script short of
# publishing, docfit and truefit on the repo, then slimfit runs the tests once
# (cargo nextest) and holds them to .slimfit/baseline.json.
set -eu
cd "$(dirname "$0")"
[ -d "$HOME/.cargo/bin" ] && PATH="$HOME/.cargo/bin:$PATH"

cargo fmt --all --check
cargo clippy --all-targets --quiet -- -D warnings
# The release script, as far as it goes without publishing: the formula it
# would write, its desc checked (`packaging/release.sh`).
sh -n packaging/release.sh
sh packaging/release-test.sh
mkdir -p .slimfit/out
DIST=.slimfit/out/dist packaging/release.sh dry >/dev/null
# The documents: each in its one home, within its budget (`docfit --help`).
docfit check > .slimfit/out/docfit.json || { cat .slimfit/out/docfit.json; exit 1; }
# Every tie truefit judges without the real systems, in one run (`truefit
# check --help`). An older truefit fails it less plainly, so the version is
# checked first, as agent-cli's `help gate` writes it.
truefit_said=$(truefit --version 2>&1) || truefit_said="no truefit: $truefit_said"
truefit_has=$(printf '%s\n' "$truefit_said" | sed -n 's/^truefit \([0-9]*\.[0-9]*\.[0-9]*\).*/\1/p')
if [ "$(printf '%s\n' 0.1.44 "$truefit_has" | sort -t. -k1,1n -k2,2n -k3,3n | sed -n 1p)" != 0.1.44 ]; then
    echo "gate: \`truefit check\` needs truefit 0.1.44 or newer, and this is: $truefit_said. Upgrade it: brew upgrade sunfmin/tap/truefit (or brew install sunfmin/tap/truefit)." >&2
    exit 1
fi
truefit check > .slimfit/out/truefit.json || { cat .slimfit/out/truefit.json; exit 1; }
# The tests, once, held to the baseline (`slimfit check --help`).
slimfit check > .slimfit/out/gate.json || { cat .slimfit/out/gate.json; exit 1; }
echo "gate: ok"
