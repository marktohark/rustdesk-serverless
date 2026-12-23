# 本次建置環境

上游基線見 [README](README.md#upstream)。hbb_common 已直接包含在原始碼中。

本次沿用上游 CI 生成的 FFI bridge，沒有執行 codegen。將 `bridges/windows-3.24/` 或 `bridges/macos-3.44/` 的內容複製到 `rustdesk/`，保留子目錄結構；僅選對應平台版本。Bridge 來自上游 commit `092d218e37c42c606f6f7acb61d75d398f2a160c` 的 CI；已比對本次基線的 FFI 公開介面相同，差異只有既有函式內容。本次新增功能重用原有 options API。

## Windows x64

- Rust 1.75.0 與 rustfmt。
- Flutter 3.24.5。
- LLVM 15.0.6 的 `bin` 設為 `LIBCLANG_PATH`。
- Visual Studio C++ 工具與 Windows SDK；本機使用 VS 18 2026。Flutter 3.24 的 `visual_studio.dart` 要新增 `18 => 'Visual Studio 18 2026'`，清除該 SDK 的 `flutter_tools.snapshot` 重新生成。VS 2022 不需要這項補丁。
- vcpkg 固定 `9e593bb18ea69cc5095e012465dcd675a822ed0d`，設 `VCPKG_ROOT`，**target 與 host triplet 都必須是 `x64-windows-static`**。只指定 target 會讓硬體編碼需要的 FFmpeg 放錯目錄。
- 依 `.github/workflows/flutter-build.yml` 套用 Flutter dropdown 修正與 RustDesk 官方 Windows 引擎。引擎 SHA-256：`ec8cabf36ee4ff24c8d98de25b00e70781eb03876265aee84d0fe554a110036e`。

在 Visual Studio 開發者環境中：

```powershell
$env:VCPKG_DEFAULT_HOST_TRIPLET='x64-windows-static'
& "$env:VCPKG_ROOT\vcpkg.exe" install --triplet x64-windows-static "--x-install-root=$env:VCPKG_ROOT\installed"
cargo +1.75.0 build --release --lib --features flutter,hwcodec,vram
cargo +1.75.0 build --release --lib -p dylib_virtual_display
cd flutter
flutter pub get --enforce-lockfile
flutter build windows --release
```

將 `target/release/deps/dylib_virtual_display.dll` 複製到 `flutter/build/windows/x64/runner/Release/`。發送整個 Release 目錄，不能只發送 EXE。

## Mac ARM64

- Rust 1.81.0、Xcode、CocoaPods、Flutter 3.44.4、GNU sed。
- Homebrew：opus、libvpx、aom、libvmaf、nasm。
- Python 3.12+；執行 `python3 scripts/build_macos_ffmpeg.py`，下載並驗證上游固定的 FFmpeg 7.1.1 SHA-512，套用相同 port patches，編譯靜態 VideoToolbox 支援。依賴放在 `build/mac-native-deps/installed/arm64-osx`。
- libyuv 使用官方 commit `cb0dd29dd2203c27fa91d87dadee38106deb2c6f`，本機安裝於 `/opt/homebrew/Cellar/libyuv/local`。
- 在隔離的來源副本套用 `.github/patches/apply_flutter_3.44_source_patches.sh`，並讓腳本使用 GNU sed。Podfile／Xcode deployment target 設為 macOS 12.3。

在 `rustdesk/` 目錄執行本機原生建置：

```sh
VCPKG_ROOT="$PWD/../build/mac-native-deps" \
cargo +1.81.0 rustc --release --lib --features flutter,hwcodec,unix-file-copy-paste -- \
  -l static=vmaf -L native=/opt/homebrew/opt/libvmaf/lib
```

Flutter 在套用補丁的副本建置；將原生庫置於該副本 `target/release/` 後，在 `flutter/` 執行：

```sh
flutter pub get
FLUTTER_XCODE_ARCHS=arm64 FLUTTER_XCODE_ONLY_ACTIVE_ARCH=YES flutter build macos --release
```

本機 `scripts/package_macos.py` 將原生庫與 libvmaf 放進 app，修正為 bundle 相對路徑後重新 ad-hoc 簽章。本次原生庫與隨附 libvmaf 的 Mach-O 最低版本是 macOS 26.0，因此成品宣告最低 macOS 26.0。它是 ARM64 的開發簽章版本，不是 Developer ID 公證發行版。
