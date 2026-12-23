#!/bin/sh
# Builds an app for iOS. Needs Xcode with the iOS SDK.
#
#   build_ios.sh [--device] NAME BUNDLE_ID MODULE.FUNCTION PACKAGE...
#
# Writes target/ios/NAME.app for the simulator, or for a device with --device. The app for a
# device has no signature: sign it with codesign and a provisioning profile before you install it.
set -eu
sdk=iphonesimulator
target=arm64-apple-ios16.0-simulator
platform=iPhoneSimulator
if [ "${1:-}" = --device ]; then
  sdk=iphoneos
  target=arm64-apple-ios16.0
  platform=iPhoneOS
  shift
fi
test $# -ge 4 || { echo "usage: build_ios.sh [--device] NAME BUNDLE_ID MODULE.FUNCTION PACKAGE..." >&2; exit 2; }
name=$1
bundle=$2
entry=$3
shift 3
# The names go to a property list and to paths.
case $name in *[!A-Za-z0-9\ _-]*) echo "the name has letters, digits, spaces, - and _ only" >&2; exit 2;; esac
case $bundle in *[!A-Za-z0-9.-]*) echo "the bundle id has letters, digits, - and . only" >&2; exit 2;; esac

rift=${RIFT:-rift}
native=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-target/ios}
app="$out/$name.app"
mkdir -p "$app"
# iOS runs no machine code that an app makes, so the app is compiled ahead of time through C.
"$rift" build --emit-c "$out/$name.c" --entry "$entry" "$@"
xcrun --sdk "$sdk" clang -target "$target" -O2 -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror \
  -c "$native/shim/rift_native_ios.m" -o "$out/$name.shim.o"
xcrun --sdk "$sdk" clang -target "$target" -O2 -c "$out/$name.c" -o "$out/$name.o"
set --
if [ $platform = iPhoneSimulator ]; then
  # The keychain is only for an app with an identity. On a device it comes from the signature, and in
  # the simulator from this section of the program, as Xcode writes it.
  cat > "$out/$name.entitlements" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>application-identifier</key><string>SIMULATOR0.$bundle</string>
  <key>keychain-access-groups</key><array><string>SIMULATOR0.$bundle</string></array>
</dict>
</plist>
EOF
  xcrun derq query -f xml -i "$out/$name.entitlements" -o "$out/$name.entitlements.der" --raw
  set -- -Wl,-sectcreate,__TEXT,__entitlements,"$out/$name.entitlements" \
    -Wl,-sectcreate,__TEXT,__ents_der,"$out/$name.entitlements.der"
fi
xcrun --sdk "$sdk" clang -target "$target" "$@" "$out/$name.o" "$out/$name.shim.o" \
  -framework UIKit -framework Metal -framework QuartzCore -framework ImageIO -framework CoreGraphics \
  -framework CoreText -framework Security -framework Foundation -o "$app/$name"
cat > "$app/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>$name</string>
  <key>CFBundleExecutable</key><string>$name</string>
  <key>CFBundleIdentifier</key><string>$bundle</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>CFBundleSupportedPlatforms</key><array><string>$platform</string></array>
  <key>MinimumOSVersion</key><string>16.0</string>
  <key>LSRequiresIPhoneOS</key><true/>
  <key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
  <key>UILaunchScreen</key><dict/>
  <key>CADisableMinimumFrameDurationOnPhone</key><true/>
  <key>UIApplicationSceneManifest</key>
  <dict><key>UIApplicationSupportsMultipleScenes</key><false/></dict>
  <key>UIRequiredDeviceCapabilities</key><array><string>arm64</string><string>metal</string></array>
  <key>UISupportedInterfaceOrientations</key>
  <array>
    <string>UIInterfaceOrientationPortrait</string>
    <string>UIInterfaceOrientationLandscapeLeft</string>
    <string>UIInterfaceOrientationLandscapeRight</string>
  </array>
  <key>UISupportedInterfaceOrientations~ipad</key>
  <array>
    <string>UIInterfaceOrientationPortrait</string>
    <string>UIInterfaceOrientationPortraitUpsideDown</string>
    <string>UIInterfaceOrientationLandscapeLeft</string>
    <string>UIInterfaceOrientationLandscapeRight</string>
  </array>
</dict>
</plist>
EOF
plutil -lint -s "$app/Info.plist"
echo "$app"
