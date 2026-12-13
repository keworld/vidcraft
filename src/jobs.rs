//! Background job channel (mpsc) for file IO and folder scans.
//!
//! The UI thread never blocks on the filesystem: each request runs on its own
//! thread and the result is polled at the start of a later frame.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::atomic::AtomicBool;

use crate::library::folder_scan::{self, ScanError, ScanItem};
use crate::playlist::{io, PlaylistItem};

/// Work the app hands to a background thread.
#[derive(Debug)]
pub enum JobRequest {
    ScanFolder {
        folder: String,
        recursive: bool,
        replace: bool,
    },
    LoadPlaylist {
        path: String,
    },
    SavePlaylist {
        path: String,
        items: Vec<PlaylistItem>,
    },
}

/// Completed work, polled by the app.
#[derive(Debug)]
pub enum JobResult {
    Scanned {
        folder: String,
        replace: bool,
        result: Result<Vec<ScanItem>, ScanError>,
    },
    PlaylistLoaded {
        path: String,
        result: Result<Vec<PlaylistItem>, String>,
    },
    PlaylistSaved {
        path: String,
        result: Result<(), String>,
    },
}

/// Spawns jobs on their own threads and collects their results.
pub struct Jobs {
    results: Sender<JobResult>,
    receiver: Receiver<JobResult>,
}

impl Jobs {
    pub fn new() -> Self {
        let (results, receiver) = channel();
        Self { results, receiver }
    }

    /// Run `request` on a background thread.
    pub fn spawn(&self, request: JobRequest) {
        let results = self.results.clone();
        std::thread::spawn(move || {
            let _ = results.send(run(request));
        });
    }

    /// Collect every result that finished since the last poll.
    pub fn poll(&self) -> Vec<JobResult> {
        let mut finished = Vec::new();
        while let Ok(result) = self.receiver.try_recv() {
            finished.push(result);
        }
        finished
    }
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

fn run(request: JobRequest) -> JobResult {
    match request {
        JobRequest::ScanFolder {
            folder,
            recursive,
            replace,
        } => {
            let result = folder_scan::scan(&folder, recursive, &AtomicBool::new(false));
            JobResult::Scanned {
                folder,
                replace,
                result,
            }
        }
        JobRequest::LoadPlaylist { path } => {
            let result = io::read(&path);
            JobResult::PlaylistLoaded { path, result }
        }
        JobRequest::SavePlaylist { path, items } => {
            let result = io::write(&path, &items);
            JobResult::PlaylistSaved { path, result }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn save_job_reports_its_result() {
        let dir = std::env::temp_dir().join(format!("vidcraft-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("list.m3u").to_string_lossy().into_owned();
        let jobs = Jobs::new();
        jobs.spawn(JobRequest::SavePlaylist {
            path: path.clone(),
            items: vec![PlaylistItem::new("/media/a.mp4")],
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut results = Vec::new();
        while Instant::now() < deadline {
            results.extend(jobs.poll());
            if !results.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(
            results.as_slice(),
            [JobResult::PlaylistSaved { result: Ok(()), .. }]
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
