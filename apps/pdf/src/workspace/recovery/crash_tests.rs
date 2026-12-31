use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
use pdfcraft_engine::{Edit, Protection, Session};

use super::{Record, Workspace};
use crate::reader::{PageMode, SavedView, Zoom};
use shell::{
    recovery::RecoveryWorkspace as _,
    session::{SessionWorkspace as _, checkpoint, load},
};

const ROOT: &str = "FOLIO_RECOVERY_TEST_ROOT";
const OPERATION: &str = "FOLIO_RECOVERY_TEST_OPERATION";
const PREFIX: &str = "folio-recovery-test-";

fn verify_root(path: &Path) {
    assert!(path.starts_with(env::temp_dir().canonicalize().unwrap()));
    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(PREFIX)
    );
}

fn spawn(root: &Path, operation: &str) -> Child {
    verify_root(root);
    let executable = env::current_exe().unwrap();
    assert!(!executable.starts_with("/Applications"));
    Command::new(executable)
        .args([
            "--exact",
            "workspace::recovery::crash_tests::recovery_child",
            "--nocapture",
        ])
        .env(ROOT, root)
        .env(OPERATION, operation)
        .spawn()
        .unwrap()
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for {path:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn first_draft(profile: &Path) -> PathBuf {
    fs::read_dir(profile.join("recovery"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "draft"))
        .unwrap()
}

fn report(root: &Path, name: &str, value: impl std::fmt::Display) {
    fs::write(root.join(name), value.to_string()).unwrap();
}

#[test]
fn restores_the_last_complete_checkpoint_after_killing_a_reader_process() {
    for mode in ["continuous", "staged"] {
        let fixture = tempfile::Builder::new().prefix(PREFIX).tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let profile = root.join("profile");
        let engine = Session::new();
        let blank = engine.create_blank(612., 792., 4).unwrap();
        for name in ["Normal.pdf", "Missing.pdf", "Dirty.pdf"] {
            fs::write(root.join(name), blank.as_slice()).unwrap();
        }
        let mut engine = engine;
        let mut dirty = blank.clone();
        if mode == "staged" {
            let id = engine.open("Dirty", None, blank.clone(), None).unwrap();
            let mut rng = 91_u32;
            let payload = (0..2 * 1024 * 1024)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    rng as u8
                })
                .collect();
            engine
                .apply(
                    id,
                    Edit::AddAttachment {
                        name: "fixture.bin".into(),
                        bytes: payload,
                        description: None,
                        mime: None,
                    },
                )
                .unwrap();
            dirty = engine.save_bytes(id).unwrap();
            fs::write(root.join("Dirty.pdf"), &*dirty).unwrap();
        }
        let locked = engine.open("Locked", None, blank.clone(), None).unwrap();
        engine
            .apply(
                locked,
                Edit::Protect(Protection {
                    open_password: Some("test password".into()),
                    ..Protection::default()
                }),
            )
            .unwrap();
        let locked = engine.save_bytes(locked).unwrap();
        fs::write(root.join("Locked.pdf"), &*locked).unwrap();

        let mut child = spawn(&root, mode);
        wait_for(&root.join("kill-ready"));
        let killed = Instant::now();
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let kill_ms = killed.elapsed().as_secs_f64() * 1000.;
        let durable = Record::body(&first_draft(&profile)).unwrap();
        let history: Vec<_> = (1..=12)
            .filter_map(|index| {
                fs::read(root.join(format!("edit-{index}.pdf")))
                    .ok()
                    .map(|bytes| (index, bytes))
            })
            .collect();
        let index = history
            .iter()
            .find(|(_, bytes)| *bytes == durable)
            .unwrap()
            .0;
        let latest = history.last().unwrap().0;
        assert!(
            latest > index,
            "work after the checkpoint must be lost only from memory"
        );
        fs::write(root.join("expected.pdf"), &durable).unwrap();
        fs::remove_file(root.join("Missing.pdf")).unwrap();
        let recovery = profile.join("recovery");
        fs::write(recovery.join("corrupt.draft"), b"incomplete record").unwrap();
        let extra = engine.create_blank(300., 500., 2).unwrap();
        let extra_record = recovery.join("extra.draft");
        Record::new(root.join("Extra.pdf"), None, None, extra.len())
            .stage(&extra_record, &extra)
            .unwrap()
            .commit()
            .unwrap();
        fs::write(root.join("expected-extra.pdf"), extra.as_slice()).unwrap();

        let started = Instant::now();
        let mut restarted = spawn(&root, "restart");
        assert!(restarted.wait().unwrap().success());
        let restart_ms = started.elapsed().as_secs_f64() * 1000.;
        assert_eq!(fs::read(root.join("Normal.pdf")).unwrap(), *blank);
        assert_eq!(fs::read(root.join("Dirty.pdf")).unwrap(), *dirty);
        assert_eq!(fs::read(root.join("Locked.pdf")).unwrap(), *locked);
        let metric = |name: &str| fs::read_to_string(root.join(name)).unwrap();
        let recovered_ms = metric(&format!("elapsed-{index}")).parse::<u64>().unwrap();
        let checkpoint_age_ms = metric("kill-at").parse::<u64>().unwrap() - recovered_ms;
        eprintln!(
            "{mode}: {} B draft, recovered edit {index}/{latest}, {:.1} ms kill/wait, {checkpoint_age_ms} ms from recovered edit to kill signal, {} μs checkpoint capture, {} μs checkpoint commit, {} μs first headless frame, {restart_ms:.1} ms child restart",
            durable.len(),
            kill_ms,
            metric("capture-us"),
            metric("commit-us"),
            metric("frame-us"),
        );
    }
}

#[gpui_kit::test]
fn recovery_child(cx: &mut TestAppContext) {
    let Some(root) = env::var_os(ROOT).map(PathBuf::from) else {
        return;
    };
    verify_root(&root);
    let mode = env::var(OPERATION).unwrap();
    let profile = root.join("profile");
    let started = Instant::now();
    let directory = profile.clone();
    let opened = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::settings::initialize(&profile, cx);
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            cx.new(|cx| {
                let mut workspace = Workspace::new(window, cx);
                workspace.restore_workspace(directory, window, cx);
                workspace.restore_drafts(window, cx);
                workspace
            })
        })
    });
    let (test_window, workspace) = cx.foreground_executor().block_test(opened).unwrap();
    let paths =
        ["Missing.pdf", "Locked.pdf", "Dirty.pdf", "Normal.pdf"].map(|name| root.join(name));
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(test_window, |_, test_window, cx| {
        test_window.render_frame(cx)
    })
    .unwrap();
    if mode == "restart" {
        report(&root, "frame-us", started.elapsed().as_micros());
        let saved: crate::workspace::window::SessionSnapshot =
            load(&profile.join("session.json")).unwrap().unwrap();
        cx.update_window(test_window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                assert_eq!(
                    serde_json::to_value(workspace.session_snapshot(None, cx)).unwrap(),
                    serde_json::to_value(&saved).unwrap(),
                );
                assert!(workspace.window_state.failed_opens.contains_key(&paths[0]));
                assert!(workspace.window_state.failed_opens.contains_key(&paths[1]));
                assert!(
                    workspace
                        .window_state
                        .publish_notices
                        .iter()
                        .any(|message| message.contains("corrupt.draft"))
                );
                assert_eq!(workspace.recovery.pending.len(), 2);
                let index = workspace
                    .recovery
                    .pending
                    .iter()
                    .position(|(_, record)| record.path == paths[2])
                    .unwrap();
                let (_, record) = &workspace.recovery.pending[index];
                let expected_view: SavedView =
                    serde_json::from_slice(&fs::read(root.join("view.json")).unwrap()).unwrap();
                assert!(record.view == Some(expected_view));
                workspace.resolve_draft(index, true, window, cx);
                let id = workspace.active.unwrap();
                let doc = workspace.session.get(id).unwrap();
                let recovered = workspace.session.recovery_snapshot(id).unwrap().bytes;
                assert_eq!(*recovered, fs::read(root.join("expected.pdf")).unwrap());
                assert!(doc.info.pages.len() > 5);
                let view = workspace.documents.get_id(id).unwrap().reader.saved_view();
                assert!(view == Some(expected_view));
                assert_eq!(workspace.recovery.pending.len(), 1);
                workspace.resolve_draft(0, true, window, cx);
                let extra = workspace
                    .session
                    .recovery_snapshot(workspace.active.unwrap())
                    .unwrap();
                assert_eq!(
                    *extra.bytes,
                    fs::read(root.join("expected-extra.pdf")).unwrap()
                );
                assert!(workspace.recovery.pending.is_empty());
            });
        })
        .unwrap();
        cx.update_window(test_window, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.unlock_test_pdf(&paths[1], "test password", window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            workspace.update(cx, |workspace, _| {
                let open: Vec<_> = workspace.documents.iter().map(|doc| &doc.path).collect();
                assert_eq!(
                    open,
                    [&paths[1], &paths[2], &paths[3], &root.join("Extra.pdf")]
                );
                let locked_view: SavedView =
                    serde_json::from_slice(&fs::read(root.join("locked-view.json")).unwrap())
                        .unwrap();
                assert!(workspace.documents[0].reader.saved_view() == Some(locked_view));
            })
        });
        return;
    }

    cx.update_window(test_window, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            for path in &paths {
                workspace.open_path(path.clone(), cx);
            }
            workspace.unlock_test_pdf(&paths[1], "test password", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        workspace.update(cx, |workspace, cx| {
            let locked = workspace
                .documents
                .iter()
                .find(|tab| tab.path == paths[1])
                .unwrap()
                .id;
            let anchor = workspace
                .documents
                .iter()
                .find(|tab| tab.path == paths[2])
                .unwrap()
                .id;
            assert!(workspace.documents.move_to(locked, anchor));
            let doc = workspace.session.get(locked).unwrap();
            let reader = &mut workspace.documents[1].reader;
            reader.set_mode(PageMode::Single);
            reader.rotate_view(&doc.info.pages);
            reader.zoom(Zoom::PdfScale(1.25), &doc.info.pages);
            reader.go_to(1);
            let view = reader.saved_view().unwrap();
            fs::write(
                root.join("locked-view.json"),
                serde_json::to_vec(&view).unwrap(),
            )
            .unwrap();
            let id = workspace
                .documents
                .iter()
                .find(|tab| tab.path == paths[2])
                .unwrap()
                .id;
            workspace.activate_document(id, cx);
            let doc = workspace.session.get(id).unwrap();
            let reader = &mut workspace
                .documents
                .iter_mut()
                .find(|tab| tab.id == id)
                .unwrap()
                .reader;
            reader.set_mode(PageMode::Single);
            reader.rotate_view(&doc.info.pages);
            reader.zoom(Zoom::PdfScale(1.75), &doc.info.pages);
            reader.go_to(2);
            let view = reader.saved_view().unwrap();
            fs::write(root.join("view.json"), serde_json::to_vec(&view).unwrap()).unwrap();
            checkpoint(workspace, true, cx);
        })
    });

    let editing_started = Instant::now();
    let mut measured = false;
    for index in 1..=12 {
        cx.update(|cx| {
            workspace.update(cx, |workspace, cx| {
                let id = workspace.active.unwrap();
                let at = workspace.session.get(id).unwrap().info.pages.len();
                assert!(workspace.apply_edit(
                    id,
                    Edit::InsertBlankPage {
                        at,
                        width: f64::from(230 + index),
                        height: 360.,
                    },
                    2,
                    cx
                ));
                let bytes = workspace.session.recovery_snapshot(id).unwrap().bytes;
                fs::write(root.join(format!("edit-{index}.pdf")), bytes.as_slice()).unwrap();
                report(
                    &root,
                    &format!("elapsed-{index}"),
                    editing_started.elapsed().as_millis(),
                );
            })
        });
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(40));
        cx.background_executor
            .advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        if index == 8 {
            let (mut measured_checkpoint, stage) = cx.update(|cx| {
                workspace.update(cx, |workspace, _| {
                    let before = Instant::now();
                    let mut candidate = workspace.checkpoints().pop().unwrap();
                    report(&root, "capture-us", before.elapsed().as_micros());
                    // Measure the commit on a disposable companion record.
                    candidate.destination = profile.join("recovery/measurement");
                    let stage = candidate
                        .record
                        .stage(&candidate.destination, &candidate.bytes)
                        .unwrap();
                    (candidate, stage)
                })
            });
            let before = Instant::now();
            stage.commit().unwrap();
            report(&root, "commit-us", before.elapsed().as_micros());
            if mode == "staged" {
                measured_checkpoint.destination = first_draft(&profile);
                let _uncommitted = measured_checkpoint
                    .record
                    .stage(&measured_checkpoint.destination, &measured_checkpoint.bytes)
                    .unwrap();
                report(&root, "kill-at", editing_started.elapsed().as_millis());
                report(&root, "kill-ready", "staged");
                wait_for(&root.join("unexpected-resume"));
            }
            measured = true;
        }
    }
    assert!(measured);
    report(&root, "kill-at", editing_started.elapsed().as_millis());
    report(&root, "kill-ready", "continuous");
    wait_for(&root.join("unexpected-resume"));
}
