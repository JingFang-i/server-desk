#!/usr/bin/env bash
# 在 CI 中导入 Developer ID，供 sidecar 签名预检和 Tauri 打包共用。
set -euo pipefail
: "${APPLE_CERTIFICATE:?需要 APPLE_CERTIFICATE（legacy p12 的 base64）}"
: "${APPLE_CERTIFICATE_PASSWORD:?需要 APPLE_CERTIFICATE_PASSWORD}"
: "${APPLE_SIGNING_IDENTITY:?需要 APPLE_SIGNING_IDENTITY}"
: "${GITHUB_ENV:?此脚本用于 GitHub Actions}"

umask 077
TMPD=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/serverdesk-signing.XXXXXX")
P12="$TMPD/cert.p12"
KB="$TMPD/build.keychain-db"
cleanup() {
  local status=$?
  rm -f -- "$P12"
  if (( status != 0 )) && [[ -f "$KB" ]]; then
    security delete-keychain "$KB" || true
  fi
}
trap cleanup EXIT

printf '%s' "$APPLE_CERTIFICATE" | base64 --decode > "$P12"
KC_PWD=$(openssl rand -hex 12)
printf '::add-mask::%s\n' "$KC_PWD"
security create-keychain -p "$KC_PWD" "$KB"
security set-keychain-settings -lut 3600 "$KB"
security unlock-keychain -p "$KC_PWD" "$KB"
security import "$P12" -k "$KB" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KC_PWD" "$KB" >/dev/null
security list-keychains -d user -s "$KB"
security default-keychain -d user -s "$KB"
printf 'SERVERDESK_SIGNING_KEYCHAIN=%s\n' "$KB" >> "$GITHUB_ENV"
echo "macOS 签名钥匙串已就绪"
