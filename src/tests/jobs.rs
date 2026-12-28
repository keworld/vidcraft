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

#[test]
fn multi_folder_batch_scan_produces_one_combined_result() {
    let dir = std::env::temp_dir().join(format!("vidcraft-jobs-batch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sub_a = dir.join("a");
    let sub_b = dir.join("b");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::create_dir_all(&sub_b).unwrap();
    std::fs::write(sub_a.join("one.mp4"), b"1").unwrap();
    std::fs::write(sub_b.join("two.mp4"), b"22").unwrap();
    let loose = dir.join("loose.mp4");
    std::fs::write(&loose, b"333").unwrap();

    let jobs = Jobs::new();
    jobs.spawn(JobRequest::ScanFolder {
        folders: vec![
            sub_a.to_string_lossy().into_owned(),
            sub_b.to_string_lossy().into_owned(),
        ],
        files: vec![PlaylistItem {
            path: loose.to_string_lossy().into_owned(),
            ..Default::default()
        }],
        recursive: false,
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
    // Exactly one result for the whole batch (no per-folder partial results
    // that could replace one another).
    assert_eq!(results.len(), 1);
    match &results[0] {
        JobResult::Scanned { label, result } => {
            assert_eq!(label, "2 folders");
            let items = result.as_ref().expect("scan succeeds");
            let mut paths: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
            paths.sort();
            let mut expected = vec![
                loose.to_string_lossy().into_owned(),
                sub_a.join("one.mp4").to_string_lossy().into_owned(),
                sub_b.join("two.mp4").to_string_lossy().into_owned(),
            ];
            expected.sort();
            assert_eq!(paths, expected);
        }
        other => panic!("expected Scanned, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
