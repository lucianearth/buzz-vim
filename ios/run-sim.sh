#!/usr/bin/env bash
# Build the app for the simulator and launch it. Needs build-rust.sh first
# (SIM_ONLY=1 is enough) and xcodegen. DEVICE picks the simulator by name
# (newest iOS when the name repeats); BUZZ_VIM_NSEC (+ BUZZ_VIM_AUTH_TAG for an
# agent key) logs in on launch, every launch: the login isn't saved, so a
# bare `simctl launch` comes up logged out and posts nothing.
# BUZZ_VIM_FORCE_PANIC=1 panics in Rust 5 s after launch, to check crash
# reporting. RELAUNCH=1 skips the build and install and launches again with
# the same env, attached to the console (the "buzz-vim crash:" lines) until
# the app exits or ^C. APP=alerts builds and launches Buzz Alerts instead,
# with the same env: it logs in from BUZZ_VIM_NSEC when the Keychain has no
# Buzz Vim login (Link.login, simulator only). BUZZ_ALERTS_DEMO=1 (APP=alerts)
# runs a local Live Activity: hurting, waiting 8 s later, ended 8 s after that.
set -euo pipefail
cd "$(dirname "$0")"
xcodegen generate --quiet
case "${APP:-vim}" in
  vim) scheme=BuzzVim bundle=com.lucianhymer.buzzvim ;;
  alerts) scheme=BuzzAlerts bundle=com.lucianhymer.buzzalerts ;;
  *) echo "APP is vim or alerts, not $APP"; exit 1 ;;
esac
device=${DEVICE:-"iPhone 17 Pro"}
udid=$(xcrun simctl list devices available -j | python3 -c '
import json, sys
name = sys.argv[1]
found = [(rt, d["udid"]) for rt, ds in json.load(sys.stdin)["devices"].items()
         if "iOS" in rt for d in ds if d["name"] == name]
def ver(rt):
    return [int(x) for x in rt.rsplit("iOS-", 1)[-1].split("-") if x.isdigit()]
print(max(found, key=lambda f: ver(f[0]))[1] if found else "")
' "$device")
[ -n "$udid" ] || { echo "no simulator named $device"; exit 1; }
[ -n "${BUZZ_VIM_NSEC:-}" ] || echo "warning: BUZZ_VIM_NSEC unset: the app starts logged out and posts no crash report"
launch() {
  SIMCTL_CHILD_BUZZ_VIM_NSEC="${BUZZ_VIM_NSEC:-}" SIMCTL_CHILD_BUZZ_VIM_AUTH_TAG="${BUZZ_VIM_AUTH_TAG:-}" \
    SIMCTL_CHILD_BUZZ_VIM_FORCE_PANIC="${BUZZ_VIM_FORCE_PANIC:-}" \
    SIMCTL_CHILD_BUZZ_ALERTS_DEMO="${BUZZ_ALERTS_DEMO:-}" xcrun simctl launch "$@" "$udid" "$bundle"
}
if [ "${RELAUNCH:-}" = 1 ]; then
  launch --terminate-running-process --console-pty
  exit
fi
# Signed to run locally, so the entitlements are embedded: an unsigned
# build gets -34018 from every Keychain write on the iOS 27 simulator.
xcodebuild -project BuzzVim.xcodeproj -scheme "$scheme" -configuration Debug \
  -destination "id=$udid" -derivedDataPath build \
  CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual PROVISIONING_PROFILE_SPECIFIER= \
  build > build.log 2>&1 \
  || { grep -E " error: " build.log | sort -u; echo "full log: ios/build.log"; exit 1; }
app=build/Build/Products/Debug-iphonesimulator/$scheme.app
xcrun simctl boot "$udid" 2>/dev/null || true
xcrun simctl install "$udid" "$app"
launch
