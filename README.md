# pinterestDigger

A Windows slideshow that starts with images in your [Eagle](https://eagle.cool/) library and follows related pins on Pinterest. Let it play, switch to a different starting point, or save a favorite back to Eagle with its source link.

**[Download the Windows x64 app](https://github.com/shimodatami/pinterestDigger/releases/latest/download/pinterestDigger.exe)** · [Release notes](https://github.com/shimodatami/pinterestDigger/releases/latest) · [Build from source](#build-from-source)

![pinterestDigger showing a sailboat at sunset with the playback controls and Save to Eagle button](docs/screenshots/player.png)

*The player with controls visible. Move the pointer away to see just the image. Both screenshots use an original local illustration, not a Pinterest feed.*

## Start watching

1. Open Eagle and select your library. Images with a Pinterest pin URL make good starting points.
2. Put `pinterestDigger.exe` in a writable folder and run it. Keep the filename for in-app updates. You need Windows x64 and the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/). No Python, local LLM, or separate model download is needed to use the app.
3. If Pinterest asks you to sign in, do so in the app's browser window. Close that window and press **R** to resume. **L** opens the sign-in window manually.
4. Press **S** only for images you want to add to the currently open Eagle library. Browsing alone does not add anything to Eagle.

To try the viewer without a Pinterest session, open **F2 → 画像を開く** and choose a local image, or use **デモ再生** for a built-in demo.

| Key | Action |
| --- | --- |
| Space | Pause or resume |
| ← / → | Previous or next image |
| E | Jump to another starting point in Eagle |
| S | Save the current image to Eagle |
| P | Open the original pin when available |
| A | Avoid the current pin and see fewer similar images |
| U | Undo the last Avoid within eight seconds |
| F2 / right-click | Settings |
| F11 / Esc | Enter or leave full screen |

## Adjust the slideshow

![Japanese settings panel showing a six-second interval, balanced exploration and the update button](docs/screenshots/settings.png)

Settings are in Japanese. The example above uses **6秒** (six seconds) and **ほどよく** (balanced). Choose **深掘り** to keep following one trail, or **寄り道** to alternate between trails. **キャッシュ制限** sets limits by age and size; both are off by default.

**Avoid履歴 → 方向別** groups similar-image feedback by its estimated description. Identical labels share a row and an on/off control, but their visual scores remain independent. **解除** pauses that row without restoring the original pins. Use **個別取消** to undo a specific Avoid. Labels are estimates, not identifications.

## Privacy and updates

- Eagle is accessed locally. WebView2 manages the Pinterest session. The app keeps settings, viewing history, Avoid feedback and cached images on this PC. It does not send your pictures to an AI service. [CLIP](assets/CLIP.md) runs on the CPU using the Windows ONNX Runtime when available. Without it, exact exclusions and tag-based feedback still work.
- Normal playback checks GitHub Releases for a stable version about once a day. To update, open **F2 → version number → 更新を確認** (check), **更新を取得** (download), then **再起動で適用** (restart to apply). The app checks an Ed25519 signature on the update manifest and verifies the EXE size and SHA-256 before replacement. This is separate from Windows Authenticode signing.
- The viewer depends on Pinterest's page layout and your access to the site. It stops on access denials and rate limits. Respect the services' terms and the rights of image creators. This is an independent project, not affiliated with Pinterest or Eagle.

## Build from source

Use Windows x64, Rust 1.100.1 (MSVC), Visual Studio C++ Build Tools and the Windows SDK. The quantized vision model is included in the checkout. From the repository root:

```sh
cargo +1.100.1 build --release --locked --bin pinterest-digger
cargo +1.100.1 test --release --locked --lib --bin pinterest-digger
```

The build creates `target/release/pinterest-digger.exe`. For the path-remapped distribution build, fetch dependencies first, then run `python tools/release_build.py`. The public verification key is included; the publisher's private signing key is not. A custom build that keeps the official updater will offer official releases, not builds from your fork.

The default unit tests do not use a live account. `tests/web_fixture_qa.py` runs isolated Windows integration tests with mock services. It needs Python 3.11, Pillow, pywin32, and a writable `TMPDIR`. See [third-party notices](THIRD-PARTY-NOTICES.txt) for component licenses.

Maintained by [shimodatami](https://github.com/shimodatami).
