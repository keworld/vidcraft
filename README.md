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
- `ffmpeg` / `ffprobe` trong `PATH` (dùng cho các tính năng xử lý media/storyboard/visualizer).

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
