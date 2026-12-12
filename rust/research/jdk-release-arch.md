# Temurin 11.0.19+7 Archive `release` & `OS_ARCH` Verification

Measured directly from the four Adoptium Temurin `jdk-11.0.19+7` archives downloaded by `rust/tools/jdk-archives.py`.

| Platform | SHA-256 (verified) | `release` path (strip-1) | `libjvm` path (strip-1) | `JAVA_VERSION` | `OS_ARCH` | `OS_NAME` |
|---|---|---|---|---|---|---|
| `windows-x64` | `4cf9a6eab52c405f470c887a2f9277a93f9d0ae681abb3dea8e26fff2051c4b4` | `release` | `bin/server/jvm.dll` | `11.0.19` | `x86_64` | `Windows` |
| `linux-x64` | `5f19fb28aea3e28fcc402b73ce72f62b602992d48769502effe81c52ca39a581` | `release` | `lib/server/libjvm.so` | `11.0.19` | `x86_64` | `Linux` |
| `macos-x64` | `fc34c4f0e590071dcd65a0f93540913466ccac3aa8caa984826713b67afb696d` | `Contents/Home/release` | `Contents/Home/lib/server/libjvm.dylib` | `11.0.19` | `x86_64` | `Darwin` |
| `macos-arm64` | `f3b416ecccf51f45cc8c986975eb7bd35e7e1ad953656ab0a807125963fcf73b` | `Contents/Home/release` | `Contents/Home/lib/server/libjvm.dylib` | `11.0.19` | `aarch64` | `Darwin` |
