#!/bin/bash
# Builds "dist/Mac Tune-up.app" for Apple silicon and Intel. Needs Rust and Xcode's command line tools.
set -e
cd "$(dirname "$0")"
export MACOSX_DEPLOYMENT_TARGET=12.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --target aarch64-apple-darwin
cargo build --release --target x86_64-apple-darwin
A="dist/Mac Tune-up.app/Contents"
rm -rf dist && mkdir -p "$A/MacOS" "$A/Resources"
cp app/Info.plist "$A/" && cp app/icon.icns "$A/Resources/"
cp LICENSE "$A/Resources/LICENSE.txt" && cp THIRD-PARTY-LICENSES.txt "$A/Resources/"
lipo -create target/{aarch64,x86_64}-apple-darwin/release/mactuneup -output "$A/MacOS/mactuneup"
codesign --force --sign - "dist/Mac Tune-up.app"
