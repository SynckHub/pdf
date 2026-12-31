#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender, bounded, unbounded};
use futures_lite::future;
use pdfcraft_engine::ocr::{Line, OcrImage};
use sha2::{Digest, Sha256};

use super::{Error, Native};

/// Closing the channel wakes every waiter, including requests queued behind a
/// native call that has yet to return.
#[derive(Clone)]
pub(crate) struct Cancellation(Sender<()>, Receiver<()>);

impl Default for Cancellation {
    fn default() -> Self {
        let (sender, receiver) = bounded(1);
        Self(sender, receiver)
    }
}

impl Cancellation {
    pub fn cancel(&self) {
        self.0.close();
    }

    pub fn is_cancelled(&self) -> bool {
        self.1.is_closed()
    }
}

type Reading = Result<Arc<[Line]>, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Preparing,
    Recognizing,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attempt {
    Normal,
    Retry,
}

pub(super) enum AttemptError {
    // See macos::native_error. Windows doesn't report this Vision error.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    Transient(String),
    Failed(Error),
}

impl From<Error> for AttemptError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

type NativeReading = Result<Vec<Line>, AttemptError>;

/// Vision reports a transient error while the OS compiles its model, which can
/// take tens of seconds when the Mac is busy. Keep retrying for about a minute
/// while the caller shows "Preparing" with Cancel.
const RETRY_DELAYS: &[Duration] = &[
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(20),
];

struct Request {
    image: OcrImage,
    language: Option<String>,
    reply: Sender<Reading>,
    progress: Option<Sender<Progress>>,
}

#[derive(Eq, Hash, PartialEq)]
struct PageContent {
    pixels: [u8; 32],
    width: u32,
    height: u32,
    language: Option<String>,
}

struct Queue(Sender<Request>);

static QUEUE: LazyLock<Result<Queue, std::io::Error>> = LazyLock::new(|| {
    Queue::start(RETRY_DELAYS, || {
        let mut native = Native::default();
        #[cfg(target_os = "macos")]
        let recognize = move |image: &OcrImage, language: Option<&str>, attempt| {
            native.recognize(image, language, attempt)
        };
        #[cfg(target_os = "windows")]
        let recognize = move |image: &OcrImage, language: Option<&str>, _| {
            native
                .recognize(image, language)
                .map_err(AttemptError::from)
        };
        recognize
    })
});

#[cfg(target_os = "macos")]
static STARTED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
pub(super) fn started() -> bool {
    STARTED.load(Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
pub(super) fn claim_warm_up() -> bool {
    !STARTED.swap(true, Ordering::Relaxed)
}

pub(super) async fn recognize(
    image: OcrImage,
    language: Option<&str>,
    cancel: &Cancellation,
    progress: Option<&Sender<Progress>>,
) -> Reading {
    #[cfg(target_os = "macos")]
    STARTED.store(true, Ordering::Relaxed);
    let queue = QUEUE
        .as_ref()
        .map_err(|error| Error::Platform(error.to_string()))?;
    queue.read(image, language, cancel, progress).await
}

impl Queue {
    fn start<R>(
        delays: &'static [Duration],
        make_recognizer: impl FnOnce() -> R + Send + 'static,
    ) -> std::io::Result<Self>
    where
        R: FnMut(&OcrImage, Option<&str>, Attempt) -> NativeReading,
    {
        let (send, receive) = unbounded::<Request>();
        thread::Builder::new()
            .name("pdf-ocr".into())
            .spawn(move || {
                let mut recognize = make_recognizer();
                // Store raster-space readings only. Placement belongs to the caller's
                // current crop, rotation and existing text layer.
                let mut pages = HashMap::<PageContent, Arc<[Line]>>::new();
                let mut ready_languages = HashSet::new();
                while let Ok(request) = receive.recv_blocking() {
                    if request.reply.is_closed() {
                        continue;
                    }
                    let key = PageContent {
                        pixels: Sha256::digest(request.image.rgba()).into(),
                        width: request.image.width(),
                        height: request.image.height(),
                        language: request.language.as_deref().map(str::to_ascii_lowercase),
                    };
                    let result = if let Some(lines) = pages.get(&key) {
                        Ok(lines.clone())
                    } else {
                        if !cfg!(target_os = "macos") || ready_languages.contains(&key.language) {
                            report_progress(request.progress.as_ref(), Progress::Recognizing);
                        }
                        request.recognize(delays, &mut recognize).map(|lines| {
                            if cfg!(target_os = "macos") {
                                ready_languages.insert(key.language.clone());
                            }
                            let lines: Arc<[Line]> = lines.into();
                            pages.insert(key, lines.clone());
                            lines
                        })
                    };
                    let _ = request.reply.try_send(result);
                }
            })?;
        Ok(Self(send))
    }

    async fn read(
        &self,
        image: OcrImage,
        language: Option<&str>,
        cancel: &Cancellation,
        progress: Option<&Sender<Progress>>,
    ) -> Reading {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (reply, result) = bounded(1);
        if cfg!(target_os = "macos") {
            report_progress(progress, Progress::Preparing);
        }
        self.0
            .try_send(Request {
                image,
                language: language.map(str::to_owned),
                reply,
                progress: progress.cloned(),
            })
            .map_err(|_| worker_stopped())?;
        let reading = future::or(
            async {
                let _ = cancel.1.recv().await;
                Err(Error::Cancelled)
            },
            async { result.recv().await.map_err(|_| worker_stopped())? },
        )
        .await;
        // The worker uses the receiver's closure to detect abandoned work.
        result.close();
        report_progress(progress, Progress::Finished);
        reading
    }
}

impl Request {
    fn recognize(
        &self,
        delays: &[Duration],
        recognize: &mut impl FnMut(&OcrImage, Option<&str>, Attempt) -> NativeReading,
    ) -> Result<Vec<Line>, Error> {
        let mut attempt = Attempt::Normal;
        let mut delays = delays.iter().copied();
        loop {
            if self.reply.is_closed() {
                return Err(Error::Cancelled);
            }
            match recognize(&self.image, self.language.as_deref(), attempt) {
                Ok(lines) => return Ok(lines),
                Err(AttemptError::Failed(error)) => return Err(error),
                Err(AttemptError::Transient(detail)) => {
                    let Some(delay) = delays.next() else {
                        return Err(Error::Platform(detail));
                    };
                    if self.reply.is_closed() {
                        return Err(Error::Cancelled);
                    }
                    report_progress(self.progress.as_ref(), Progress::Preparing);
                    let start = std::time::Instant::now();
                    while let Some(remaining) = delay.checked_sub(start.elapsed()) {
                        if self.reply.is_closed() {
                            return Err(Error::Cancelled);
                        }
                        thread::sleep(remaining.min(Duration::from_millis(50)));
                    }
                    attempt = Attempt::Retry;
                }
            }
        }
    }
}

fn report_progress(progress: Option<&Sender<Progress>>, state: Progress) {
    if let Some(progress) = progress {
        let _ = progress.try_send(state);
    }
}

fn worker_stopped() -> Error {
    Error::Platform("OCR worker stopped".into())
}

#[cfg(test)]
mod tests;
