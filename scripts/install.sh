#!/bin/sh
# Zero-dependency POSIX installer for Stack0 Rift.
#
# Environment variables:
#   RIFT_VERSION      Release tag to install (e.g. v0.1.0, or latest). Defaults to latest GitHub release.
#   RIFT_INSTALL_DIR  Destination directory for the `rift` binary (default: $HOME/.local/bin).
#   RIFT_BASE_URL     Base URL for release downloads (default: https://github.com/stack0dev/rift/releases/download).
#   RIFT_REPO         GitHub owner/repo (default: stack0dev/rift).
#   RIFT_API_URL      GitHub Releases API URL when resolving latest version.
set -eu

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || err "required command not found: $1"
}

fetch() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$dest"
    else
        case "$url" in
            file://*)
                cp "${url#file://}" "$dest"
                ;;
            *)
                if command -v wget >/dev/null 2>&1; then
                    wget -qO "$dest" "$url"
                else
                    err "either curl or wget is required to download Rift"
                fi
                ;;
        esac
    fi
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Darwin) os_triple="apple-darwin" ;;
        Linux) os_triple="unknown-linux-gnu" ;;
        *) err "unsupported operating system: ${os}" ;;
    esac

    case "$arch" in
        arm64|aarch64) arch_triple="aarch64" ;;
        x86_64|amd64) arch_triple="x86_64" ;;
        *) err "unsupported architecture: ${arch}" ;;
    esac

    printf '%s-%s\n' "$arch_triple" "$os_triple"
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print tolower($1)}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print tolower($1)}'
    else
        err "neither sha256sum nor shasum found; cannot verify archive checksum"
    fi
}

tmpdir=""
stage=""

cleanup() {
    if [ -n "$stage" ]; then
        rm -f "$stage"
    fi
    if [ -n "$tmpdir" ]; then
        rm -rf "$tmpdir"
    fi
}

trap cleanup EXIT HUP INT TERM

need_cmd uname
need_cmd mktemp
need_cmd awk
need_cmd tar

tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/rift-install.XXXXXX")"

repo="${RIFT_REPO:-stack0dev/rift}"
base_url="${RIFT_BASE_URL:-https://github.com/${repo}/releases/download}"
base_url="${base_url%/}"
api_url="${RIFT_API_URL:-https://api.github.com/repos/${repo}/releases/latest}"
install_dir="${RIFT_INSTALL_DIR:-${HOME:?HOME must be set}/.local/bin}"

version="${RIFT_VERSION:-}"
if [ -z "$version" ] || [ "$version" = "latest" ]; then
    need_cmd sed
    need_cmd head
    api_json="${tmpdir}/latest.json"
    fetch "$api_url" "$api_json" || err "failed to fetch latest release metadata from ${api_url}"
    version="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$api_json" | head -n 1)"
    [ -n "$version" ] || err "could not determine latest Rift release tag"
else
    case "$version" in
        v*) ;;
        *) version="v${version}" ;;
    esac
fi

target="$(detect_target)"
archive="rift-${version}-${target}.tar.gz"
archive_url="${base_url}/${version}/${archive}"
sums_url="${base_url}/${version}/SHA256SUMS.txt"

archive_path="${tmpdir}/${archive}"
sums_path="${tmpdir}/SHA256SUMS.txt"

say "Downloading Rift ${version} (${target})..."
fetch "$archive_url" "$archive_path" || err "failed to download ${archive_url}"
fetch "$sums_url" "$sums_path" || err "failed to download ${sums_url}"

expected="$(awk -v file="$archive" '{
    name = $2
    sub(/^\*/, "", name)
    sub(/^\.\//, "", name)
    if (name == file) {
        print tolower($1)
        exit
    }
}' "$sums_path")"

if [ -z "$expected" ]; then
    err "checksum entry for ${archive} not found in SHA256SUMS.txt"
fi

case "$expected" in
    *[!0-9a-f]*) err "invalid checksum format for ${archive} in SHA256SUMS.txt" ;;
esac

if [ "${#expected}" -ne 64 ]; then
    err "invalid checksum length for ${archive} in SHA256SUMS.txt"
fi

actual="$(sha256_file "$archive_path")"
if [ "$actual" != "$expected" ]; then
    err "SHA-256 checksum mismatch for ${archive} (expected ${expected}, got ${actual})"
fi

mkdir -p "${tmpdir}/extract"
tar -xzf "$archive_path" -C "${tmpdir}/extract"
[ -f "${tmpdir}/extract/rift" ] || err "archive ${archive} did not contain a 'rift' binary"

mkdir -p "$install_dir"
stage="${install_dir}/.rift.tmp.$$"
cp "${tmpdir}/extract/rift" "$stage"
chmod 755 "$stage"
mv -f "$stage" "${install_dir}/rift"
stage=""

say "Installed rift ${version} to ${install_dir}/rift"

case ":${PATH:-}:" in
    *":${install_dir}:"*) ;;
    *)
        say ""
        say "Add ${install_dir} to your PATH to run 'rift' directly:"
        say "  export PATH=\"${install_dir}:\$PATH\""
        ;;
esac
