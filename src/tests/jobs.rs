//! Tests for `src/jobs`.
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
        items: vec![PlaylistItem {
            path: "/media/a.mp4".into(),
            ..Default::default()
        }],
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
