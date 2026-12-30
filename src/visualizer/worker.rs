//! Analysis worker: one thread per session decodes, analyses and forwards
//! timestamped band frames over a bounded channel.
//!
//! Backpressure is the point: when the channel is full (UI behind, window
//! hidden) the thread blocks in `send`, FFmpeg blocks on the pipe, and no CPU
//! is burned. The controller owns the child handle so it can kill a thread
//! blocked in a pipe read.

use std::io;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::thread::JoinHandle;

use super::analyzer::Analyzer;
use super::decoder::{AudioInput, FfmpegSource, PcmReader, FFT_SIZE, HOP_SIZE, SAMPLE_RATE};
use super::timeline::TimelineFrame;
use super::waveform::{envelope, WAVEFORM_POINTS};

/// Channel depth: about 3 seconds at 60 frames per second.
pub const CHANNEL_FRAMES: usize = 180;

/// One running analysis session.
pub struct Worker {
    source: FfmpegSource,
    rx: Option<Receiver<TimelineFrame>>,
    thread: Option<JoinHandle<()>>,
    finished: bool,
}

impl Worker {
    /// Start FFmpeg at `start` seconds and the analysis thread for `bands`.
    pub fn spawn(input: &AudioInput, start: f64, bands: usize) -> io::Result<Self> {
        let mut source = FfmpegSource::spawn(input, start)?;
        let stdout = source
            .take_stdout()
            .ok_or_else(|| io::Error::other("ffmpeg stdout not piped"))?;
        let (tx, rx) = sync_channel(CHANNEL_FRAMES);
        let thread = std::thread::Builder::new()
            .name("visualizer".to_string())
            .spawn(move || run(stdout, Analyzer::new(bands), start, tx))?;
        Ok(Self {
            source,
            rx: Some(rx),
            thread: Some(thread),
            finished: false,
        })
    }

    /// Next analyzed frame, if one is ready.
    pub fn try_recv(&mut self) -> Option<TimelineFrame> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(frame) => Some(frame),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.finished = true;
                None
            }
        }
    }

    /// The decode/analysis thread has ended (file decoded to its end, or an
    /// error killed it).
    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Kill FFmpeg and release the channel. Safe repeatedly.
    /// The thread is detached (not joined) so the UI never blocks on a stuck pipe.
    pub fn stop(&mut self) {
        self.source.kill();
        // Dropping the receiver unblocks a thread waiting in send.
        drop(self.rx.take());
        // Detach: thread exits once pipe closes / send fails after kill+drop.
        self.thread.take();
        self.finished = true;
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Decode -> window -> analyse -> send, until EOF or a dead channel.
fn run(stdout: impl io::Read, mut analyzer: Analyzer, start: f64, tx: SyncSender<TimelineFrame>) {
    let mut reader = PcmReader::new(stdout);
    let mut window = vec![0.0f32; FFT_SIZE];
    if reader.read(&mut window).is_err() {
        return;
    }
    let mut read_total = FFT_SIZE as u64;
    loop {
        let bands = analyzer.process(&window);
        let waveform = envelope(&window, WAVEFORM_POINTS);
        // The window's center in media time.
        let time = start + (read_total as f64 - FFT_SIZE as f64 / 2.0) / f64::from(SAMPLE_RATE);
        if tx
            .send(TimelineFrame {
                time,
                bands,
                waveform,
            })
            .is_err()
        {
            return;
        }
        // Slide by one hop, reusing the window buffer.
        window.copy_within(HOP_SIZE.., 0);
        let tail = &mut window[FFT_SIZE - HOP_SIZE..];
        if reader.read(tail).is_err() {
            return;
        }
        read_total += HOP_SIZE as u64;
    }
}

#[cfg(test)]
#[path = "../tests/visualizer/worker.rs"]
mod tests;
