#!/usr/bin/env sh
# Prepare (and, with --publish, publish) a signed AmberSight release.
#
#   scripts/release.sh <version>            prepare only (the default)
#   scripts/release.sh <version> --publish  also create the GitHub release
#
# Before running it, build the packages for each computer with the existing
# scripts (scripts/package.sh, scripts/package.ps1 on Windows,
# scripts/package-linux-arm64.sh, ...) and gather them in dist/. Whatever
# exists of these is included:
#   ambersight-<v>-windows-x86_64.zip         ambersight-<v>-windows-x86_64-setup.exe
#   ambersight-<v>-linux-x86_64.tar.gz        ambersight-<v>-linux-aarch64.tar.gz
#   ambersight-<v>-darwin-arm64.tar.gz        ambersight-<v>-darwin-x86_64.tar.gz
#   ambersight_<v>_amd64.deb                  ambersight_<v>_arm64.deb
#   ambersight-<v>-1.x86_64.rpm               ambersight-<v>-1.aarch64.rpm
#   ambersight-cuda-<v>-linux-x86_64.tar.gz   (the NVIDIA add-on, made by
#                                              scripts/package.sh on Linux x86_64)
#   ambersight-openvino-<v>-linux-x86_64.tar.gz (the Intel graphics add-on, made
#                                              by scripts/package-openvino-addon.sh)
#   ambersight-amd-<v>-linux-x86_64.tar.gz (the AMD graphics add-on, made
#                                              by scripts/package-amd-addon.sh)
#   ambersight-lang-<code>-<v>.json          (one per language pack, made by
#                                              scripts/package-lang.sh; required)
# Any 64-bit Intel/AMD Linux package needs all three add-ons beside it: AmberSight
# downloads them from the same release when it finds an NVIDIA card, Intel
# graphics with Intel's compute driver, or AMD graphics with the Vulkan driver.
#
# It writes dist/release-<v>/SHA256SUMS over them and signs it with the
# offline release key (dist/release-<v>/SHA256SUMS.sig), using this
# machine's built program (`ambersight release-sign`). The updater in
# AmberSight refuses any release whose SHA256SUMS.sig does not match the
# public key built into it.
#
# Key: $RELEASE_KEY, default ~/.ambersight-release/release-key.pk8 (see
# RELEASING.md; never commit it). Program: $AMBERSIGHT_BIN, default
# target/release/ambersight (built if missing).
#
# --publish runs `gh release create v<v>` in the public repository
# ($RELEASE_REPO, default HuskerMinion/AmberSight: the one the updater reads)
# with every package plus SHA256SUMS and SHA256SUMS.sig, for the tag v<v>
# already pushed there. It refuses a private repository (the updater could
# not see the release). After that it also runs scripts/package-repo.sh to
# update the apt/dnf repository (committed, not pushed).
set -eu
cd "$(dirname "$0")/.."

usage() { echo "usage: scripts/release.sh <version> [--publish]" >&2; exit 2; }
[ $# -ge 1 ] || usage
v=${1#v}
publish=0
[ $# -le 2 ] || usage
case "${2:-}" in
  "") ;;
  --publish) publish=1 ;;
  *) usage ;;
esac
case "$v" in
  *[!0-9.]* | "" | .* | *.) echo "version must look like 1.2.3, not '$v'" >&2; exit 2 ;;
esac

own=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ "$own" != "$v" ]; then
  echo "warning: Cargo.toml says version $own, not $v (the updater checks the program reports $v)" >&2
fi

# Known dependency advisories (scripts/check-deps.sh): nothing is signed over one.
if cargo audit --version >/dev/null 2>&1; then
  sh scripts/check-deps.sh || exit 1
else
  echo "warning: cargo-audit is not installed here, so the dependency check did not run; run scripts/check-deps.sh where it is (before building)" >&2
fi

key=${RELEASE_KEY:-$HOME/.ambersight-release/release-key.pk8}
[ -f "$key" ] || { echo "release key not found: $key (see RELEASING.md)" >&2; exit 1; }

bin=${AMBERSIGHT_BIN:-target/release/ambersight}
if [ ! -x "$bin" ]; then
  cargo build --release
  bin=target/release/ambersight
fi

files=""
for f in \
  "ambersight-$v-windows-x86_64.zip" "ambersight-$v-windows-x86_64-setup.exe" \
  "ambersight-$v-linux-x86_64.tar.gz" "ambersight-$v-linux-aarch64.tar.gz" \
  "ambersight-$v-darwin-arm64.tar.gz" "ambersight-$v-darwin-x86_64.tar.gz" \
  "ambersight_${v}_amd64.deb" "ambersight_${v}_arm64.deb" \
  "ambersight-$v-1.x86_64.rpm" "ambersight-$v-1.aarch64.rpm" \
  "ambersight-cuda-$v-linux-x86_64.tar.gz" "ambersight-openvino-$v-linux-x86_64.tar.gz" \
  "ambersight-amd-$v-linux-x86_64.tar.gz"; do
  if [ -f "dist/$f" ]; then
    files="$files $f"
  fi
done
[ -n "$files" ] || { echo "no packages for $v in dist/" >&2; exit 1; }

# Language packs (scripts/package-lang.sh): every pack this version pins must be in the release,
# byte for byte, or the installed program refuses to download that language.
for l in lang/*.json; do
  code=$(basename "$l" .json)
  case "$code" in en|en-XA) continue ;; esac
  f="ambersight-lang-$code-$v.json"
  [ -f "dist/$f" ] || { echo "dist/$f is missing: run scripts/package-lang.sh" >&2; exit 1; }
  cmp -s "$l" "dist/$f" || { echo "dist/$f differs from $l (the pinned pack): run scripts/package-lang.sh again from the release tree" >&2; exit 1; }
  files="$files $f"
done
case "$files" in
  *"linux-x86_64.tar.gz"* | *"_amd64.deb"* | *".x86_64.rpm"*)
    case "$files" in
      *"ambersight-cuda-$v-linux-x86_64.tar.gz"*) ;;
      *) echo "dist/ambersight-cuda-$v-linux-x86_64.tar.gz is missing (the NVIDIA add-on the Linux x86_64 packages download): run scripts/package-cuda-addon.sh" >&2; exit 1 ;;
    esac
    case "$files" in
      *"ambersight-openvino-$v-linux-x86_64.tar.gz"*) ;;
      *) echo "dist/ambersight-openvino-$v-linux-x86_64.tar.gz is missing (the Intel graphics add-on the Linux x86_64 packages download): run scripts/package-openvino-addon.sh" >&2; exit 1 ;;
    esac
    case "$files" in
      *"ambersight-amd-$v-linux-x86_64.tar.gz"*) ;;
      *) echo "dist/ambersight-amd-$v-linux-x86_64.tar.gz is missing (the AMD graphics add-on the Linux x86_64 packages download): run scripts/package-amd-addon.sh" >&2; exit 1 ;;
    esac ;;
esac

# The AMD add-on's helper must be this version's (AmberSight refuses a helper
# of another version) and carry its graphics library.
amd="dist/ambersight-amd-$v-linux-x86_64.tar.gz"
if [ -f "$amd" ]; then
  list=$(tar -tzf "$amd")
  for want in "ambersight-amd-$v-linux-x86_64/ambersight-ai-amd" "ambersight-amd-$v-linux-x86_64/libwebgpu_dawn.so"; do
    printf '%s\n' "$list" | grep -qx "$want" || { echo "$amd has no $want" >&2; exit 1; }
  done
  if [ "$(uname -s)-$(uname -m)" = "Linux-x86_64" ]; then
    # (Under set -e a failing $(...) would end the script silently and leave the folder.)
    t=$(mktemp -d)
    hv=""
    if tar -xzf "$amd" -C "$t"; then
      hv=$("$t/ambersight-amd-$v-linux-x86_64/ambersight-ai-amd" --version 2>/dev/null) || hv=""
    else
      echo "$amd could not be unpacked" >&2
    fi
    rm -rf "$t"
    [ "$hv" = "$v" ] || { echo "$amd: its helper says version '$hv', not $v: run scripts/package-amd-addon.sh again from the release tree" >&2; exit 1; }
  else
    echo "note: not on Linux x86_64, so the AMD helper's version was not run-checked" >&2
  fi
fi

# Both add-ons carry ONNX Runtime's bridge library, and one process may load
# either first (a computer with both cards): they must be the same file.
cuda="dist/ambersight-cuda-$v-linux-x86_64.tar.gz"
ov="dist/ambersight-openvino-$v-linux-x86_64.tar.gz"
if [ -f "$cuda" ] && [ -f "$ov" ]; then
  shared_sum() {
    t=$(mktemp -d)
    if tar -xzf "$1" -C "$t" --wildcards '*/libonnxruntime_providers_shared.so' 2>/dev/null; then
      f=$(find "$t" -name libonnxruntime_providers_shared.so | head -1)
      [ -n "$f" ] && { sha256sum "$f" 2>/dev/null || shasum -a 256 "$f"; } | cut -d' ' -f1
    fi
    rm -rf "$t"
  }
  a=$(shared_sum "$cuda"); b=$(shared_sum "$ov")
  if [ -z "$a" ] || [ "$a" != "$b" ]; then
    echo "libonnxruntime_providers_shared.so differs between the NVIDIA ($a) and Intel ($b) add-ons: both must come from the same ONNX Runtime" >&2
    exit 1
  fi
fi

out="dist/release-$v"
mkdir -p "$out"
if command -v sha256sum >/dev/null 2>&1; then
  sum="sha256sum"
else
  sum="shasum -a 256" # macOS
fi
# Names only (no folders), as the updater looks them up.
# shellcheck disable=SC2086
(cd dist && $sum $files) > "$out/SHA256SUMS"
# Fails when the key is not the one built into the program.
"$bin" release-sign --key "$key" "$out/SHA256SUMS"
echo "release $v prepared in $out:"
cat "$out/SHA256SUMS"

if [ $publish = 1 ]; then
  command -v gh >/dev/null 2>&1 || { echo "gh (GitHub CLI) is needed to publish" >&2; exit 1; }
  repo=${RELEASE_REPO:-HuskerMinion/AmberSight}
  private=$(gh repo view "$repo" --json isPrivate --jq .isPrivate) || { echo "cannot see $repo" >&2; exit 1; }
  [ "$private" = false ] || { echo "$repo is private: the updater could not see this release" >&2; exit 1; }
  assets=""
  for f in $files; do assets="$assets dist/$f"; done
  # shellcheck disable=SC2086
  gh release create "v$v" --repo "$repo" $assets "$out/SHA256SUMS" "$out/SHA256SUMS.sig" \
    --title "AmberSight $v" --notes "AmberSight $v" --verify-tag
  echo "published v$v in $repo"
  # The apt/dnf repository (its own repository; never pushed from here).
  if [ -d "${PACKAGES_REPO:-$HOME/projects/ambersight-packages}/.git" ]; then
    scripts/package-repo.sh "$v" --commit || echo "warning: the package repository was not updated (scripts/package-repo.sh $v --commit)" >&2
  else
    echo "package repository not found: run scripts/package-repo.sh $v --commit when it exists (RELEASING.md)"
  fi
  echo "next, with the owner's OK: the Docker images (RELEASING.md step 7):"
  echo "  gh workflow run docker.yml -R $repo -f tag=v$v"
else
  echo "not published (add --publish to publish it)"
fi
