//! Tests for `src/update.rs` state machine and skip/visibility policy.
use super::*;

fn release(version: &str) -> Release {
    let body = format!(
        r#"{{"version":"{version}","notes":"- Test","assets":{{"windows":{{"size":4,"sha256":"94ee059335e587e501cc4bf90613e0814f00a7b08bc7c648fd865a2af6a22cc2"}}}}}}"#
    );
    let manifest: vidcraft_update::Manifest = serde_json::from_str(&body).unwrap();
    Release::from_parts(manifest, body.into_bytes(), "fixture".to_string())
}

fn ver(s: &str) -> Version {
    Version::parse(s).unwrap()
}

#[test]
fn auto_respects_skipped_version_but_manual_ignores_it() {
    let mut updater = Updater::new();
    updater.state = State::Checking(Trigger::Auto);
    updater.apply(
        Msg::Checked(Ok(Some(release("0.12.0")))),
        Some(&ver("0.12.0")),
    );
    assert!(matches!(updater.state, State::Idle));

    updater.state = State::Checking(Trigger::Auto);
    updater.apply(
        Msg::Checked(Ok(Some(release("0.12.0")))),
        Some(&ver("0.11.0")),
    );
    match &updater.state {
        State::Available(r) => assert_eq!(r.manifest.version, ver("0.12.0")),
        other => panic!("expected Available, got {other:?}"),
    }
    assert_eq!(updater.available_version(), Some(&ver("0.12.0")));

    updater.state = State::Checking(Trigger::Manual);
    updater.trigger = Trigger::Manual;
    updater.apply(
        Msg::Checked(Ok(Some(release("0.12.0")))),
        Some(&ver("0.12.0")),
    );
    assert!(matches!(updater.state, State::Available(_)));
}

#[test]
fn manual_reports_up_to_date_and_error_while_auto_error_is_silent() {
    let mut updater = Updater::new();
    updater.state = State::Checking(Trigger::Manual);
    updater.apply(Msg::Checked(Ok(None)), None);
    assert!(matches!(updater.state, State::UpToDate));

    updater.state = State::Checking(Trigger::Manual);
    updater.apply(Msg::Checked(Err("mạng lỗi".into())), None);
    match &updater.state {
        State::Failed(e) => assert_eq!(e, "mạng lỗi"),
        other => panic!("expected Failed, got {other:?}"),
    }

    updater.state = State::Checking(Trigger::Auto);
    updater.apply(Msg::Checked(Err("mạng lỗi".into())), None);
    assert!(matches!(updater.state, State::Idle));
}

#[test]
fn download_progress_and_install_messages_drive_state() {
    let mut updater = Updater::new();
    updater.state = State::Downloading(0);
    updater.apply(Msg::Progress(25), None);
    updater.apply(Msg::Progress(100), None);
    assert!(matches!(updater.state, State::Downloading(100)));
    updater.apply(Msg::Downloaded(Ok("/tmp/vidcraft.deb".into())), None);
    assert!(matches!(updater.state, State::Ready(_)));

    updater.state = State::Downloading(10);
    updater.apply(Msg::Downloaded(Err("hash sai".into())), None);
    assert!(matches!(updater.state, State::Failed(_)));

    updater.apply(Msg::Installed(Err("hủy polkit".into())), None);
    assert!(matches!(updater.state, State::Failed(_)));
    updater.apply(Msg::Installed(Ok(())), None);
    assert!(matches!(updater.state, State::Idle));
}

#[test]
fn duplicate_checks_are_blocked_and_manual_upgrades_auto() {
    let mut updater = Updater::new();
    updater.state = State::Checking(Trigger::Auto);
    updater.trigger = Trigger::Auto;
    updater.check(None, Trigger::Manual);
    assert!(matches!(updater.state, State::Checking(Trigger::Manual)));
    assert_eq!(updater.trigger, Trigger::Manual);

    // Manual during Auto keeps the original Auto trigger.
    updater.state = State::Checking(Trigger::Auto);
    updater.trigger = Trigger::Auto;
    updater.check(None, Trigger::Auto);
    assert!(matches!(updater.state, State::Checking(Trigger::Auto)));

    // No second task when downloading, ready or installing.
    for busy in [
        State::Downloading(10),
        State::Ready("/tmp/vidcraft.deb".into()),
        State::Installing,
    ] {
        updater.state = busy;
        updater.check(None, Trigger::Manual);
        assert!(updater.state.is_busy());
    }
}

#[test]
fn dialog_visibility_defers_auto_dialogs_in_fullscreen() {
    let available = State::Available(release("0.12.0"));
    assert!(!should_show_dialog(&available, Trigger::Auto, true));
    assert!(should_show_dialog(&available, Trigger::Auto, false));
    // Manual check leaves fullscreen before showing the dialog (N4/F6).
    assert!(should_show_dialog(&available, Trigger::Manual, false));
    assert!(!should_show_dialog(
        &State::Checking(Trigger::Auto),
        Trigger::Auto,
        false
    ));
    assert!(should_show_dialog(
        &State::Checking(Trigger::Manual),
        Trigger::Manual,
        false
    ));
    assert!(!should_show_dialog(&State::UpToDate, Trigger::Auto, false));
    assert!(should_show_dialog(&State::UpToDate, Trigger::Manual, false));
    assert!(!should_show_dialog(
        &State::Failed("x".into()),
        Trigger::Auto,
        false
    ));
    assert!(should_show_dialog(
        &State::Failed("x".into()),
        Trigger::Manual,
        false
    ));
    assert_eq!(current_version(), ver("0.11.1"));
}
