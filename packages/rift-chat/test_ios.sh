#!/bin/sh
# Runs the app in a new iOS simulator, which the script deletes. The argument is a folder for pictures
# of the screen. Needs Xcode with an iOS simulator. The server is a program, so the test uses no key.
set -eu
cd "$(dirname "$0")/../.."
. packages/rift-chat/packages.sh
. packages/rift-chat/server.sh
rift=${RIFT:-rift}
pictures=${1:-target/ios-test}
export OUT=target/ios-test
mkdir -p "$pictures"
# The build for a device is only compiled: to run it needs a signature.
sh packages/rift-native/build_ios.sh --device "Chat Device" dev.rift.chat chats.phone $packages &
device=$!
sh packages/rift-native/build_ios.sh "Chat Check" dev.rift.chatcheck check_phone.phone $packages &
check=$!
sh packages/rift-native/build_ios.sh Chat dev.rift.chat chats.phone $packages
wait "$device"
wait "$check"
work=$(mktemp -d "$PWD/$OUT/chat.XXXXXXXX")
simulator=$(xcrun simctl create "rift test" com.apple.CoreSimulator.SimDeviceType.iPhone-16)
server=
trap 'test -z "$server" || stop_server "$work"; rmdir "$work"
  xcrun simctl shutdown "$simulator" 2> /dev/null || true; xcrun simctl delete "$simulator"' EXIT
xcrun simctl bootstatus "$simulator" -b > /dev/null
start_server "$work" 5

xcrun simctl install "$simulator" "$OUT/Chat Check.app"
SIMCTL_CHILD_RIFT_CHAT_URL="$RIFT_CHAT_URL" xcrun simctl launch "$simulator" dev.rift.chatcheck
home=$(xcrun simctl get_app_container "$simulator" dev.rift.chatcheck data)
file="$home/Library/Application Support/Rift Chat/chats.json"
seconds=0
while ! grep -q "Part 40" "$file" 2> /dev/null && [ $seconds -lt 40 ]; do
  sleep 1
  seconds=$((seconds + 1))
done
xcrun simctl io "$simulator" screenshot "$pictures/Chat reply.png" 2> /dev/null
cat "$home/Documents/report.txt"
grep -q '^ok: ' "$home/Documents/report.txt"
grep -q "Part 40" "$file" || { echo "failed: a reply is in the file on iOS"; exit 1; }
echo "ok: a reply is in the file on iOS"

# With no key and no server for tests, the app asks for a key.
xcrun simctl install "$simulator" "$OUT/Chat.app"
xcrun simctl launch "$simulator" dev.rift.chat
sleep 3
xcrun simctl io "$simulator" screenshot "$pictures/Chat.png" 2> /dev/null
xcrun simctl spawn "$simulator" launchctl list | grep "UIKitApplication:dev.rift.chat\[" > /dev/null ||
  { echo "failed: the app ended"; exit 1; }
echo "ok: the app runs, and $pictures has pictures of it"
