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
4. Dùng Inno Setup 6: `ISCC.exe /O"dist" /F"vidcraft-setup" scripts\vidcraft-setup.iss`.

Installer đặt FFmpeg vào `<install>\ffmpeg\`. VidCraft tìm công cụ theo thứ tự: `<app>\ffmpeg\<tool>` -> `<app>\<tool>` -> `PATH`, nên bản cài bình thường không cần cài FFmpeg vào PATH. Muốn dùng FFmpeg khác: thay file trong `<install>\ffmpeg\` hoặc đặt `ffmpeg.exe`/`ffprobe.exe` cạnh `vidcraft.exe`.

FFmpeg có giấy phép LGPL/GPL tùy build; bản GPL phải được phân phối kèm license/notice.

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
