#!/usr/bin/env bash
set -Eeuo pipefail

usage() {
  cat <<'EOF'
Usage: ./scripts/package-plugin.sh [plugin_dir_name]

Build and package a plugin from plugins/<plugin_dir_name>. Defaults to
dlna-renderer. The plugin directory must contain manifest.toml and a Rust
Cargo.toml project.
EOF
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi
if [[ $# -gt 1 ]]; then
  usage >&2
  exit 2
fi

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
plugin_name="${1:-dlna-renderer}"
plugin_dir="$repo_root/plugins/$plugin_name"
manifest="$plugin_dir/manifest.toml"

if [[ ! -d "$plugin_dir" ]]; then
  echo "Error: plugin directory not found: $plugin_dir" >&2
  exit 1
fi
if [[ ! -f "$manifest" ]]; then
  echo "Error: plugin manifest not found: $manifest" >&2
  exit 1
fi
if [[ ! -f "$plugin_dir/Cargo.toml" ]]; then
  echo "Error: Cargo.toml not found: $plugin_dir/Cargo.toml" >&2
  exit 1
fi

parser_status=42
if command -v python3 >/dev/null 2>&1; then
  set +e
  manifest_values="$(python3 - "$manifest" <<'PYTHON'
import sys
try:
    import tomllib
except ImportError:
    raise SystemExit(42)
with open(sys.argv[1], "rb") as f:
    manifest = tomllib.load(f)
plugin = manifest.get("plugin", {})
runtime = manifest.get("runtime", {})
values = (plugin.get("id"), plugin.get("version"), runtime.get("entrypoint"))
if not all(isinstance(value, str) and value for value in values):
    raise SystemExit("manifest.toml must define plugin.id, plugin.version, and runtime.entrypoint")
print("\n".join(values))
PYTHON
)"
  parser_status=$?
  set -e
fi
if [[ "$parser_status" -eq 42 ]]; then
  # Basic TOML string-value fallback for systems without Python 3.11+.
  manifest_values="$(awk '
    /^\[plugin\][[:space:]]*$/ { section = "plugin"; next }
    /^\[runtime\][[:space:]]*$/ { section = "runtime"; next }
    /^\[/ { section = "" }
    section == "plugin" && /^id[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); id = $0 }
    section == "plugin" && /^version[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); version = $0 }
    section == "runtime" && /^entrypoint[[:space:]]*=/ { sub(/^[^=]*=[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); entrypoint = $0 }
    END { if (id == "" || version == "" || entrypoint == "") exit 1; print id "\n" version "\n" entrypoint }
  ' "$manifest")" || {
    echo "Error: could not read plugin.id, plugin.version, and runtime.entrypoint from manifest.toml." >&2
    exit 1
  }
elif [[ "$parser_status" -ne 0 ]]; then
  echo "Error: could not parse manifest.toml with python3 tomllib." >&2
  exit 1
fi

mapfile -t manifest_fields <<< "$manifest_values"
plugin_id="${manifest_fields[0]:-}"
version="${manifest_fields[1]:-}"
entrypoint="${manifest_fields[2]:-}"
if [[ -z "$plugin_id" || -z "$version" || -z "$entrypoint" ]]; then
  echo "Error: manifest must define plugin.id, plugin.version, and runtime.entrypoint." >&2
  exit 1
fi
if [[ "$plugin_id" == *'/'* || "$plugin_id" == *'..'* || "$version" == *'/'* || "$version" == *'..'* || "$entrypoint" == */* || "$entrypoint" == *'..'* ]]; then
  echo "Error: plugin.id, plugin.version, and runtime.entrypoint must be safe file names." >&2
  exit 1
fi

case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  armv7l|armv7) arch=armv7 ;;
  i?86) arch=i386 ;;
  *) arch="$(uname -m | tr -c 'A-Za-z0-9._-' '-')" ;;
esac

echo "Building $plugin_id $version ($arch)..."
cargo build --release --manifest-path "$plugin_dir/Cargo.toml"

binary="$plugin_dir/target/release/$entrypoint"
if [[ ! -f "$binary" ]]; then
  echo "Error: compiled entrypoint not found: $binary" >&2
  echo "Ensure runtime.entrypoint matches the Cargo binary target name." >&2
  exit 1
fi

dist_dir="$repo_root/dist"
stage_root="$(mktemp -d "${TMPDIR:-/tmp}/sora-plugin-package.XXXXXXXX")"
trap 'rm -rf -- "$stage_root"' EXIT
stage_dir="$stage_root/$plugin_id"
mkdir -p "$dist_dir" "$stage_dir"
cp -- "$manifest" "$stage_dir/manifest.toml"
cp -- "$binary" "$stage_dir/$entrypoint"
chmod 755 "$stage_dir/$entrypoint"

archive_name="$plugin_id-$version-linux-$arch.tar.gz"
archive="$dist_dir/$archive_name"
checksum_file="$archive.sha256"
tar -C "$stage_root" -czf "$archive" "$plugin_id"

if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$archive" > "$checksum_file"
elif command -v shasum >/dev/null 2>&1; then
  shasum -a 256 "$archive" > "$checksum_file"
else
  echo "Error: sha256sum or shasum is required to write the checksum file." >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256="$(sha256sum "$archive" | awk '{print $1}')"
else
  sha256="$(shasum -a 256 "$archive" | awk '{print $1}')"
fi
size="$(du -h "$archive" | awk '{print $1}')"

echo
echo "Archive:  $archive"
echo "Size:     $size"
echo "SHA-256:  $sha256"
echo "Checksum: $checksum_file"
echo
echo "Upload $archive in SoraAudio Web UI: Settings -> Plugins -> Install / Upgrade."
