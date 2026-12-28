//! FFmpeg decode source: one child process per analysis session, read as
//! mono f32 little-endian frames from stdout.
//!
//! No shell is involved: arguments are passed as an argv array, so Unicode
//! paths and names starting with `-` are safe.

use std::ffi::OsString;
use std::io::{self, Read};
use std::process::{Child, ChildStdout, Command, Stdio};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn configure_child_command(cmd: &mut Command) {
    cmd.stdin(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Sample rate the analyzer works at.
pub const SAMPLE_RATE: u32 = 48_000;
/// Analysis window length in samples (~85 ms).
pub const FFT_SIZE: usize = 4096;
/// Samples advanced between two windows (60 frames per second).
pub const HOP_SIZE: usize = 800;

/// The FFmpeg program: one constant, no scattered literals.
pub const FFMPEG: &str = "ffmpeg";

/// Audio the visualizer decodes: the file, the selected stream and an
/// optional external audio file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInput {
    pub path: String,
    /// Selected audio track ff-index inside `path`.
    pub stream: Option<u32>,
    /// External audio file when the selected track lives outside `path`.
    pub external: Option<String>,
}

/// The FFmpeg argv for decoding `input` from `start` seconds to raw PCM.
pub fn build_args(input: &AudioInput, start: f64) -> Vec<OsString> {
    let start = format!("{:.3}", start.max(0.0));
    // An external audio file is the whole source: the main file is not
    // needed, so only one input is opened.
    let source = input.external.as_deref().unwrap_or(&input.path);
    let map = match (&input.external, input.stream) {
        (Some(_), _) => "0:a:0".to_string(),
        (None, Some(stream)) => format!("0:{stream}"),
        (None, None) => "0:a:0".to_string(),
    };
    let rate = SAMPLE_RATE.to_string();
    [
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-ss",
        &start,
        "-i",
        source,
        "-map",
        &map,
        "-vn",
        "-sn",
        "-ac",
        "1",
        "-ar",
        &rate,
        "-f",
        "f32le",
        "pipe:1",
    ]
    .map(OsString::from)
    .to_vec()
}

/// A running FFmpeg child and its piped stdout.
pub struct FfmpegSource {
    child: Child,
    stdout: Option<ChildStdout>,
}

impl FfmpegSource {
    pub fn spawn(input: &AudioInput, start: f64) -> io::Result<Self> {
        let mut cmd = Command::new(FFMPEG);
        cmd.args(build_args(input, start))
            .stdout(Stdio::piped())
            // Decode errors are reported by the empty output, never by a
            // wall of FFmpeg noise on the app's stderr.
            .stderr(Stdio::null());
        configure_child_command(&mut cmd);
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take();
        Ok(Self { child, stdout })
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.stdout.take()
    }

    /// Kill and reap the child. Safe to call repeatedly.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for FfmpegSource {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Reads fixed-size f32le blocks from a PCM stream, reusing one byte buffer.
pub struct PcmReader<R> {
    reader: R,
    bytes: Vec<u8>,
}

impl<R: Read> PcmReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            bytes: Vec::new(),
        }
    }

    /// Fill `out` with little-endian f32 samples; fails on EOF or a short
    /// read (the analysis session then simply ends).
    pub fn read(&mut self, out: &mut [f32]) -> io::Result<()> {
        self.bytes.resize(out.len() * 4, 0);
        self.reader.read_exact(&mut self.bytes)?;
        for (sample, chunk) in out.iter_mut().zip(self.bytes.as_chunks::<4>().0) {
            *sample = f32::from_le_bytes(*chunk);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/decoder.rs"]
mod tests;
