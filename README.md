# VidCraft

VidCraft là trình phát video/audio desktop viết bằng Rust, dùng `egui/eframe` cho giao diện và `libmpv` cho playback.

## Tính năng

- Phát video/audio local thông qua `mpv` (hỗ trợ các định dạng mà mpv/FFmpeg hỗ trợ).
- Playlist: thêm/mở file/thư mục, sắp xếp, lặp (Off/One/All), shuffle, lưu/mở playlist.
- Điều khiển playback: play/pause, seek, tốc độ phát, âm lượng/mute, A-B loop, frame step.
- Phụ đề: chọn track, độ trễ, mã hóa, nạp phụ đề ngoài.
- Storyboard/thumbnail seek: xem trước khi rê thanh seek.
- Audio visualizer khi phát file không có video thật.
- **Equalizer (EQ) âm thanh**: 3–31 band (mặc định 10), preset dựng sẵn, lưu/nạp preset JSON, auto preamp, bật/tắt nhanh (`E` mở panel, `Ctrl+E` bật/tắt EQ).

## Yêu cầu

- Linux desktop (dự án đang phát triển/chạy chính trên Linux).
- Rust toolchain (stable).
- `libmpv` (thư viện và runtime).
- FFmpeg/ffprobe: bản Windows đóng gói trong `<install>\ffmpeg\` và được ưu tiên trước `PATH`; trên Linux/macOS cài `ffmpeg`/`ffprobe` (hoặc đặt chúng trong thư mục `ffmpeg\` cạnh executable).

Ví dụ cài trên Arch Linux:

```bash
sudo pacman -S mpv ffmpeg rust
```

## Build

```bash
cargo build --release
```

Binary:

```bash
target/release/vidcraft
```

Chạy bản debug:

```bash
cargo run
```

## Windows installer (bundled FFmpeg)

`scripts\vidcraft-setup.iss` gói `vidcraft.exe`, `libmpv-2.dll`, FFmpeg và license/notice của nó vào `vidcraft-setup.exe`:

1. `cargo build --release`
2. Copy `libmpv-2.dll` cạnh `target\release\vidcraft.exe` (đây là DLL mà exe import; không dùng `mpv-2.dll`).
3. Copy `ffmpeg.exe`, `ffprobe.exe`, `LICENSE.txt` and `NOTICE.txt` vào `vendor\ffmpeg\` (ví dụ bản "essentials" Windows của FFmpeg; bản GPL phải kèm license/notice).
4. Dùng Inno Setup 6: `ISCC.exe /DAppVersion=X.Y.Z /O"dist" /F"vidcraft-setup" scripts\vidcraft-setup.iss`.

Installer cài theo từng người dùng (`PrivilegesRequired=lowest`, không UAC), giữ `AppId` cố định để nâng cấp không hỏi lại; App giữ mutex `VidcraftRunning` để bộ cài chờ app thoát khi silent update. Installer đặt FFmpeg vào `<install>\ffmpeg\`. VidCraft tìm công cụ theo thứ tự: `<app>\ffmpeg\<tool>` -> `<app>\<tool>` -> `PATH`, nên bản cài bình thường không cần cài FFmpeg vào PATH. Muốn dùng FFmpeg khác: thay file trong `<install>\ffmpeg\` hoặc đặt `ffmpeg.exe`/`ffprobe.exe` cạnh `vidcraft.exe`.

FFmpeg có giấy phép LGPL/GPL tùy build; bản GPL phải được phân phối kèm license/notice.

## Tự động cập nhật

VidCraft kiểm tra bản phát hành trên GitHub Releases qua HTTPS khi khởi động (mặc định bật; tắt trong **Preferences > Application > Auto check for update**), hoặc chọn **Help > Check for Update...** để kiểm tra thủ công. Khi có bản mới, hộp thoại hiện phiên bản, dung lượng và ghi chú với các nút **Cập nhật** / **Để sau** / **Bỏ qua bản này**. Quá trình tải chạy nền, hiển thị phần trăm và cho phép ẩn; không mở thêm task khi đang kiểm tra/tải/cài. Hộp thoại tự động hoãn khi toàn màn hình (kiểm tra thủ công thoát fullscreen trước khi hiện).

Chỉ chấp nhận gói xác thực: `latest.json` được ký bằng **minisign 2 (SLH-DSA-SHA2-128s, mặc định)** với tệp chữ ký `latest.json.minisig2` (khóa công khai nhúng trong `crates/vidcraft-update/src/lib.rs`), gói có kích thước và **SHA-256** khớp manifest, tên gói cố định, giới hạn 1 MiB cho metadata và 1 GiB cho gói, không hạ cấp. **Khóa công khai phát hành đã cấu hình** trong `crates/vidcraft-update/src/lib.rs`
(dòng 2 của `~/.vidcraft-release/vidcraft-release.pub`); private key giữ ngoài repo/offline, không tạo lại cặp khóa. App chỉ
nhận manifest ký bằng khóa SLH-DSA này (không nhận chữ ký Ed25519/minisign 0.x); chữ ký/hash sai sẽ fail-closed. Các khóa/fixture
trong unit test chỉ dùng cho test, không dùng cho bản phát hành.

- **Windows:** bộ cài Inno Setup chạy silent (`/SP- /SILENT /SUPPRESSMSGBOXES /NORESTART /RELAUNCH=1`), cài theo người dùng không UAC và mở lại app. Lưu vị trí phát trước khi nâng cấp; cấu hình người dùng không bị xóa.
- **Linux:** GUI **không bao giờ chạy root**. Nếu ứng dụng được cài từ gói đúng contract, `pkexec` gọi helper root `/usr/lib/vidcraft/vidcraft-updater <thư mục gói>`; helper xác minh lại manifest/chữ ký/kích thước/SHA-256 trong thư mục tạm riêng (từ chối symlink, vượt kích thước, gói cũ) rồi dùng `apt-get install -y` hoặc `pacman -U --noconfirm` (**không** `pacman -Sy`). Contract gói do bên đóng gói ngoài repo sở hữu: `/usr/bin/vidcraft`, `/usr/lib/vidcraft/vidcraft-updater` (root, 0755, cùng phiên bản app), `/usr/share/vidcraft/install-kind` (`deb` hoặc `arch`) và polkit action `io.github.keworld.vidcraft.update` với `org.freedesktop.policykit.exec.path` trỏ tới helper; phụ thuộc `pkexec` (`policykit-1` cho deb, `polkit` cho Arch). Build helper: `cargo build -p vidcraft-update --release --bin vidcraft-updater`.
- **Fallback thủ công:** bản chạy bằng `cargo run`, bản thiếu marker/helper/policy, hoặc lỗi hủy xác thực polkit sẽ không tự cài; app báo lỗi kèm đường dẫn gói hoặc mở trang <https://github.com/keworld/vidcraft/releases> để cài tay (bản cũ vẫn chạy bình thường).

### Phát hành bản đã ký

1. Cặp khóa phát hành **đã tồn tại** tại `~/.vidcraft-release/vidcraft-release.{key,pub}` (minisign 2 SLH-DSA); giữ nguyên, không tạo lại. Chỉ khi khóa bị mất mới tạo cặp mới bằng `minisign -G -p vidcraft-release.pub -s vidcraft-release.key` (mặc định là SLH-DSA; **không** dùng `-E`), rồi cập nhật `PUBLIC_KEY` theo dòng 2 của `.pub`. Private key ở `~/.vidcraft-release/` (ngoài repo, 600), public key đã nhúng `PUBLIC_KEY`. Đồng bộ phiên bản `Cargo.toml` / `scripts/vidcraft-setup.iss` / tag `vX.Y.Z`.
2. Build 3 gói vào `dist/`: `vidcraft-setup.exe`, `vidcraft.deb`, `vidcraft.pkg.tar.zst` (kèm helper root cho Linux).
3. `python3 scripts/make_manifest.py X.Y.Z` (đọc `notes.md`, ghi `dist/latest.json` với size/SHA-256), sau đó `minisign -S -s "$HOME/.vidcraft-release/vidcraft-release.key" -m dist/latest.json` (minisign 2 mặc định tạo `dist/latest.json.minisig2`). Kiểm tra lại: `minisign -V -p "$HOME/.vidcraft-release/vidcraft-release.pub" -m dist/latest.json`.
4. `gh release create "vX.Y.Z" --title "vX.Y.Z" --notes-file notes.md` kèm 3 gói, `latest.json` và `latest.json.minisig2` (bản stable, không pre-release). Người dùng bản cũ trước khi có updater phải cài tay một lần.

## Phím tắt hữu ích

- `Space`: Play/Pause
- `Left/Right`: Seek
- `Up/Down`: Tăng/giảm âm lượng
- `M`: Mute
- `E`: Mở/đóng Equalizer
- `Ctrl+E`: Bật/tắt Equalizer
- `F`: Fullscreen (tùy cấu hình phím tắt trong app)

## Cấu hình

VidCraft lưu cấu hình người dùng trong thư mục cấu hình của ứng dụng (Linux: `~/.config/VidCraft/`).

## License

Dự án phát hành theo giấy phép [MIT](LICENSE).
