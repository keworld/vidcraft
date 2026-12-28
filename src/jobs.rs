//! Background job channel (mpsc) for file IO and folder scans.
//!
//! The UI thread never blocks on the filesystem: each request runs on its own
//! thread and the result is polled at the start of a later frame.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::atomic::AtomicBool;

use crate::library::folder_scan::{self, ScanError};
use crate::playlist::{io, PlaylistItem};

/// Work the app hands to a background thread.
#[derive(Debug)]
pub enum JobRequest {
    /// Collect one Open Folder batch on a single thread: every folder in
    /// `folders` plus the loose `files` given alongside them. Running all of
    /// them in one job avoids parallel scans replacing each other's results.
    ScanFolder {
        folders: Vec<String>,
        files: Vec<PlaylistItem>,
        recursive: bool,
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
        label: String,
        result: Result<Vec<PlaylistItem>, ScanError>,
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
            folders,
            files,
            recursive,
        } => {
            let label = match folders.len() {
                0 => "files".to_string(),
                1 => folders[0].clone(),
                n => format!("{n} folders"),
            };
            let cancellation = AtomicBool::new(false);
            let mut items = files;
            let mut first_error = None;
            for folder in &folders {
                match folder_scan::scan(folder, recursive, &cancellation) {
                    Ok(scanned) => {
                        items.extend(scanned.into_iter().map(|item| PlaylistItem {
                            path: item.path,
                            title: item.title,
                            ..PlaylistItem::default()
                        }));
                    }
                    Err(ScanError::Cancelled) => {
                        first_error = Some(ScanError::Cancelled);
                        break;
                    }
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
            let result = match first_error {
                Some(ScanError::Cancelled) => Err(ScanError::Cancelled),
                Some(err) if items.is_empty() => Err(err),
                _ => Ok(items),
            };
            JobResult::Scanned { label, result }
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
#[path = "tests/jobs.rs"]
mod tests;
