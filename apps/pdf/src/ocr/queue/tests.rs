use std::{
    pin::pin,
    sync::{Mutex, mpsc},
    time::Duration,
};

use super::*;

fn image(value: u8) -> OcrImage {
    OcrImage::new(1, 1, vec![value, value, value, 255]).unwrap()
}

/// The production schedule waits about a minute; tests keep its shape at a
/// fraction of the time.
const TEST_DELAYS: &[Duration] = &[Duration::from_millis(1); 3];

#[test]
fn concurrent_reads_share_one_result_and_cancelled_queue_entries_are_skipped() {
    future::block_on(async {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let native_calls = calls.clone();
        let (entered, started) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let queue = Queue::start(TEST_DELAYS, move || {
            move |image: &OcrImage, _: Option<&str>, _| {
                let value = image.rgba()[0];
                native_calls.lock().unwrap().push(value);
                if value == 1 {
                    entered.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                Ok(Vec::new())
            }
        })
        .unwrap();

        let active = Cancellation::default();
        let queued = Cancellation::default();
        let waiting = Cancellation::default();
        let mut first = pin!(queue.read(image(1), Some("en-US"), &active, None));
        assert!(future::poll_once(first.as_mut()).await.is_none());
        started.recv_timeout(Duration::from_secs(5)).unwrap();

        let mut abandoned = pin!(queue.read(image(2), None, &queued, None));
        assert!(future::poll_once(abandoned.as_mut()).await.is_none());
        let mut duplicate = pin!(queue.read(image(1), Some("EN-us"), &waiting, None));
        assert!(future::poll_once(duplicate.as_mut()).await.is_none());

        queued.cancel();
        assert!(matches!(abandoned.await, Err(Error::Cancelled)));
        active.cancel();
        assert!(matches!(first.await, Err(Error::Cancelled)));
        assert_eq!(*calls.lock().unwrap(), [1]);
        release.send(()).unwrap();

        let shared = duplicate.await.unwrap();
        let cached = queue
            .read(image(1), Some("en-us"), &waiting, None)
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&cached, &shared));
        queue
            .read(image(3), Some("en-us"), &waiting, None)
            .await
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), [1, 3]);
    });
}

#[test]
fn language_and_raster_shape_are_part_of_the_key_and_errors_are_retryable() {
    future::block_on(async {
        let queue = Queue::start(TEST_DELAYS, || {
            let mut calls = 0;
            move |_: &OcrImage, _: Option<&str>, _| {
                calls += 1;
                if calls == 1 {
                    return Err(Error::Platform("failed attempt".into()).into());
                }
                Ok(vec![Line {
                    words: vec![pdfcraft_engine::ocr::Word::new(
                        calls.to_string(),
                        [0., 0., 1., 1.],
                        "test",
                    )],
                }])
            }
        })
        .unwrap();
        let cancel = Cancellation::default();
        let wide = || OcrImage::new(2, 1, vec![255; 8]).unwrap();
        let tall = || OcrImage::new(1, 2, vec![255; 8]).unwrap();
        assert!(queue.read(wide(), None, &cancel, None).await.is_err());
        for (raster, language, expected) in [
            (wide(), None, "2"),
            (wide(), Some("en"), "3"),
            (tall(), None, "4"),
            (wide(), None, "2"),
        ] {
            let lines = queue.read(raster, language, &cancel, None).await.unwrap();
            assert_eq!(lines[0].words[0].text, expected);
        }
    });
}

#[test]
fn transient_errors_retry_with_fresh_requests_and_cache_the_recovered_result() {
    future::block_on(async {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let native_calls = calls.clone();
        let queue = Queue::start(TEST_DELAYS, move || {
            move |_: &OcrImage, _: Option<&str>, attempt| {
                let mut calls = native_calls.lock().unwrap();
                calls.push(attempt);
                if calls.len() <= 2 {
                    Err(AttemptError::Transient("model unavailable".into()))
                } else {
                    Ok(Vec::new())
                }
            }
        })
        .unwrap();
        let (progress, updates) = unbounded();
        let cancel = Cancellation::default();
        let lines = queue
            .read(image(1), None, &cancel, Some(&progress))
            .await
            .unwrap();
        let updates: Vec<_> = std::iter::from_fn(|| updates.try_recv().ok()).collect();
        assert!(updates.starts_with(&[Progress::Preparing]) || cfg!(target_os = "windows"));
        assert!(
            updates.ends_with(&[Progress::Preparing, Progress::Preparing, Progress::Finished,])
        );
        let cached = queue.read(image(1), None, &cancel, None).await.unwrap();
        assert!(Arc::ptr_eq(&lines, &cached));
        queue.read(image(2), None, &cancel, None).await.unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [
                Attempt::Normal,
                Attempt::Retry,
                Attempt::Retry,
                Attempt::Normal
            ]
        );
    });
}

#[test]
fn persistent_errors_stop_at_the_retry_limit_and_keep_the_final_detail() {
    future::block_on(async {
        let queue = Queue::start(TEST_DELAYS, || {
            let mut attempts = 0;
            move |_: &OcrImage, _: Option<&str>, _| {
                attempts += 1;
                Err(AttemptError::Transient(format!("model error {attempts}")))
            }
        })
        .unwrap();
        let result = queue
            .read(image(1), None, &Cancellation::default(), None)
            .await;
        assert!(matches!(result, Err(Error::Platform(detail)) if detail == "model error 4"));
    });
}

#[test]
fn cancelled_recognition_discards_a_transient_error_without_retrying() {
    future::block_on(async {
        let (entered, started) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let queue = Queue::start(TEST_DELAYS, move || {
            move |image: &OcrImage, _: Option<&str>, attempt| {
                assert_eq!(attempt, Attempt::Normal);
                if image.rgba()[0] == 1 {
                    entered.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(5)).unwrap();
                    Err(AttemptError::Transient("model unavailable".into()))
                } else {
                    Ok(Vec::new())
                }
            }
        })
        .unwrap();
        let cancel = Cancellation::default();
        let mut read = pin!(queue.read(image(1), None, &cancel, None));
        assert!(future::poll_once(read.as_mut()).await.is_none());
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        cancel.cancel();
        assert!(matches!(read.await, Err(Error::Cancelled)));
        release.send(()).unwrap();
        queue
            .read(image(2), None, &Cancellation::default(), None)
            .await
            .unwrap();
    });
}
