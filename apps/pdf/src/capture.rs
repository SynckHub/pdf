//! Draw a window into a PNG without activating the reader.
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui_kit::{AnyWindowHandle, App, Entity, prelude::*};

use crate::workspace::Workspace;

pub(crate) fn start(
    path: PathBuf,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    cx: &mut App,
) {
    let executor = cx.background_executor().clone();
    let mode = std::env::var("PDF_CAPTURE_MODE").unwrap_or_default();
    if matches!(mode.as_str(), "interaction" | "interaction-pass-2") {
        interaction(path, window, workspace, mode == "interaction-pass-2", cx);
        return;
    }
    if mode == "steps" {
        steps(path, window, workspace, cx);
        return;
    }
    let captures_ocr = matches!(
        mode.as_str(),
        "ocr-banner" | "ocr-progress" | "ocr-selection"
    );
    let timeout = Duration::from_secs(if mode == "ocr-selection" { 180 } else { 30 });
    cx.spawn(async move |cx| {
        let start = Instant::now();
        let mut ocr_started = false;
        let image = loop {
            executor.timer(Duration::from_millis(32)).await;
            match cx.update_window(window, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
                if !workspace.read(cx).ready_for_capture() {
                    return None;
                }
                if captures_ocr {
                    let ready = workspace.update(cx, |workspace, cx| {
                        workspace.stage_ocr_capture(&mode, &mut ocr_started, cx)
                    });
                    if !ready {
                        return None;
                    }
                    window.refresh();
                    window.draw(cx).clear(cx);
                }
                Some(window.render_to_image())
            }) {
                Ok(Some(image)) => break image,
                Ok(None) if start.elapsed() < timeout => {}
                Ok(None) => {
                    break Err(
                        std::io::Error::other("PDF pages were not ready for capture").into(),
                    );
                }
                Err(error) => break Err(error),
            }
        };
        let result: gpui_kit::Result<()> = executor
            .spawn(async move {
                image?.save(&path)?;
                eprintln!("{}", path.display());
                Ok(())
            })
            .await;
        if let Err(error) = result {
            eprintln!("PDF capture: {error:#}");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Sample the hidden window's GPUI draw path at a nominal 120 Hz, without GPU
/// readback or a displayed window. The caller collects peak RSS with time(1).
pub(crate) fn benchmark(
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    open_started: Instant,
    cx: &mut App,
) {
    const INTERVAL: Duration = Duration::from_micros(8_333);
    let executor = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let result: gpui_kit::Result<()> = async {
            let mode = std::env::var("PDF_BENCH").unwrap_or_default();
            let with_accessibility = mode == "full-ax";
            if with_accessibility {
                cx.update_window(window, |_, window, _| request_accessibility(window))??;
            }
            let mut draw = |position| {
                cx.update_window(window, |_, window, cx| {
                    let start = Instant::now();
                    let reader = workspace.read(cx);
                    if let Some((page, fraction)) = position {
                        reader.benchmark_position(page, fraction);
                    }
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let duration = start.elapsed();
                    let reader = workspace.read(cx);
                    let (first, sharp, blanks) = reader.benchmark_rasters(window.scale_factor());
                    (
                        duration,
                        first,
                        sharp,
                        blanks,
                        reader.benchmark_page_count(),
                        reader.benchmark_cache_bytes(),
                        window.is_a11y_active(),
                    )
                })
            };

            let (first, pages) = loop {
                let (_, first, _, _, pages, _, active) = draw(None)?;
                if with_accessibility && !active {
                    return Err(std::io::Error::other("The benchmark accessibility tree did not activate").into());
                }
                if first {
                    break (open_started.elapsed(), pages);
                }
                if open_started.elapsed() > Duration::from_secs(30) {
                    return Err(std::io::Error::other("First raster timed out").into());
                }
                executor.timer(Duration::from_millis(1)).await;
            };

            if pages < 3 {
                return Err(std::io::Error::other("Pass a PDF with at least three pages").into());
            }

            let full_scroll = matches!(mode.as_str(), "full" | "full-ax");
            let scroll_pages = if full_scroll {
                pages - 1
            } else {
                (pages - 1).min(24)
            };
            let frame_count = if full_scroll {
                scroll_pages * 6 + 1
            } else {
                240
            };
            let mut frames = Vec::with_capacity(frame_count);
            let mut blank_frames = 0;
            let mut peak_cache_bytes = 0;
            let scroll_started = Instant::now();
            for frame in 0..frame_count {
                let position = frame * scroll_pages;
                let steps = if full_scroll {
                    frame_count - 1
                } else {
                    frame_count
                };
                let (duration, _, _, blanks, _, bytes, active) = draw(Some((
                    position / steps,
                    (position % steps) as f32 / steps as f32,
                )))?;
                if active != with_accessibility {
                    return Err(std::io::Error::other("Accessibility state changed during the benchmark").into());
                }
                frames.push(duration);
                blank_frames += usize::from(blanks > 0);
                peak_cache_bytes = peak_cache_bytes.max(bytes);
                let next = scroll_started + INTERVAL * (frame as u32 + 1);
                executor
                    .timer(next.saturating_duration_since(Instant::now()))
                    .await;
            }
            let jump_started = Instant::now();
            let target = pages - 2;
            let mut sharp = draw(Some((target, 0.)))?.2;
            while !sharp {
                if jump_started.elapsed() > Duration::from_secs(30) {
                    return Err(std::io::Error::other("Sharp raster after jump timed out").into());
                }
                executor.timer(Duration::from_millis(1)).await;
                sharp = draw(None)?.2;
            }
            let after_jump = jump_started.elapsed();

            frames.sort_unstable();
            let ms = |time: Duration| time.as_secs_f64() * 1_000.;
            eprintln!(
                "pages={pages} frames={frame_count} accessibility={with_accessibility} blank_frames={blank_frames} \
                 peak_raster_cache_bytes={peak_cache_bytes} \
                 draw_p50_ms={:.2} draw_p95_ms={:.2} draw_max_ms={:.2} \
                 first_raster_ms={:.2} sharp_after_jump_ms={:.2}",
                ms(frames[frame_count / 2]),
                ms(frames[frame_count * 95 / 100]),
                ms(frames[frame_count - 1]),
                ms(first),
                ms(after_jump),
            );
            Ok(())
        }
        .await;
        if let Err(error) = result {
            eprintln!("PDF benchmark: {error:#}");
            std::process::exit(1);
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn request_accessibility(window: &gpui_kit::Window) -> gpui_kit::Result<()> {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSArray;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window)
        .map_err(|_| std::io::Error::other("Could not get the benchmark window's AppKit view"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err(std::io::Error::other("Expected an AppKit benchmark window").into());
    };
    // SAFETY: GPUI lends its own live AppKit view on the main thread. It
    // installs AccessKit on the window's content view, above this view.
    // The local query activates that adapter without showing the window.
    unsafe {
        let native_window: *mut AnyObject =
            msg_send![handle.ns_view.cast::<AnyObject>().as_ptr(), window];
        let content: *mut AnyObject = msg_send![native_window, contentView];
        let _: Option<Retained<NSArray<AnyObject>>> = msg_send![content, accessibilityChildren];
    }
    Ok(())
}

fn interaction(
    path: PathBuf,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    pass_two: bool,
    cx: &mut App,
) {
    let executor = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let result: gpui_kit::Result<()> = async {
            let names: &[&str] = if pass_two {
                &[
                    "ink-tool",
                    "ink-drag",
                    "ink-committed",
                    "toolbar-above",
                    "toolbar-below",
                    "autoscroll-start",
                    "autoscroll-held",
                    "autoscroll-released",
                    "annotation-ready",
                    "annotation-scroll-start",
                    "annotation-scroll-held",
                    "annotation-scroll-released",
                    "form-tool",
                    "form-focused",
                    "form-typed",
                    "form-committed",
                ]
            } else {
                &[
                    "note-tool",
                    "note-editor",
                    "note-typed",
                    "note-committed",
                    "selection-toolbar",
                    "highlight-tool",
                    "highlight-drag",
                    "highlight-committed",
                ]
            };
            for (frame, name) in names.iter().enumerate() {
                let hold = name.ends_with("scroll-held");
                let release = name.ends_with("scroll-released");
                let dragging = hold || name.ends_with("scroll-start");
                let started = Instant::now();
                loop {
                    executor.timer(Duration::from_millis(32)).await;
                    let ready = cx.update_window(window, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        // Drawing a held drag advances the scroll and can enqueue
                        // another page, so these steps use the frame clock.
                        if !hold && !release && !workspace.read(cx).ready_for_capture() {
                            return false;
                        }
                        if hold && started.elapsed() < Duration::from_millis(450) {
                            return false;
                        }
                        let events = workspace.update(cx, |workspace, cx| {
                            if pass_two {
                                workspace.stage_pass_two_frame(frame, window, cx)
                            } else {
                                workspace.stage_interaction_frame(frame, window, cx)
                            }
                        });
                        let Some(events) = events else { return false };
                        for event in events {
                            window.dispatch_event(event, cx);
                        }
                        true
                    })?;
                    if ready {
                        break;
                    }
                    if started.elapsed() > Duration::from_secs(30) {
                        return Err(std::io::Error::other(format!(
                            "Interaction frame {name} timed out"
                        ))
                        .into());
                    }
                }
                let started = Instant::now();
                let image = loop {
                    executor.timer(Duration::from_millis(32)).await;
                    if let Some(image) = cx.update_window(window, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        (dragging || workspace.read(cx).ready_for_capture())
                            .then(|| window.render_to_image())
                    })? {
                        break image?;
                    }
                    if started.elapsed() > Duration::from_secs(30) {
                        return Err(std::io::Error::other(format!(
                            "Interaction raster {name} timed out"
                        ))
                        .into());
                    }
                };
                let file = path.join(format!("{:02}-{name}.png", frame + 1));
                image.save(&file)?;
                eprintln!("{}", file.display());
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            eprintln!("PDF capture: {error:#}");
            std::process::exit(1);
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Play `PDF_CAPTURE_STEPS` in the hidden window, as a person would, and save
/// a picture at each `shot=<name>`. The steps are apart by spaces:
/// `click=x,y`, `twice=x,y`, `point=x,y`, `drag=x,y,x,y`, `keys=cmd-a`,
/// `type=word`, `wait=<ms>` or the name of an action, as `pdf::ShowSign`.
/// `tap=x,y` is a click that saves every frame that follows, whatever still loads.
fn steps(path: PathBuf, window: AnyWindowHandle, workspace: Entity<Workspace>, cx: &mut App) {
    use gpui_kit::{
        Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
        PlatformInput, point, px,
    };
    let executor = cx.background_executor().clone();
    let steps = std::env::var("PDF_CAPTURE_STEPS")
        .unwrap_or_default()
        .leak();
    cx.spawn(async move |cx| {
        let result: gpui_kit::Result<()> = async {
            let draw = async |cx: &mut gpui_kit::AsyncApp| -> gpui_kit::Result<()> {
                let start = Instant::now();
                let mut frames = 0;
                while frames < 3 || start.elapsed() < Duration::from_millis(200) {
                    executor.timer(Duration::from_millis(32)).await;
                    let ready = cx.update_window(window, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        workspace.read(cx).ready_for_capture()
                    })?;
                    if ready || start.elapsed() > Duration::from_secs(10) {
                        frames += 1;
                    }
                }
                Ok(())
            };
            draw(cx).await?;
            for step in steps.split(' ').filter(|step| !step.is_empty()) {
                let (kind, value) = step.split_once('=').unwrap_or(("action", step));
                let at: Vec<f32> = value.split(',').filter_map(|n| n.parse().ok()).collect();
                let place = |index: usize| point(px(at[index]), px(at[index + 1]));
                let mut events = Vec::new();
                let mut press = |from, to, click_count| {
                    // `pick` is a click with Command, and `menu` one with the right button.
                    let button = match kind {
                        "menu" => MouseButton::Right,
                        _ => MouseButton::Left,
                    };
                    let modifiers = match kind {
                        "pick" => Modifiers::command(),
                        _ => Modifiers::none(),
                    };
                    events.push(PlatformInput::MouseMove(MouseMoveEvent {
                        position: from,
                        ..Default::default()
                    }));
                    if click_count == 0 {
                        return;
                    }
                    events.push(PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: from,
                        click_count,
                        modifiers,
                        ..Default::default()
                    }));
                    if from != to {
                        for part in 1..=8 {
                            let part = part as f32 / 8.;
                            events.push(PlatformInput::MouseMove(MouseMoveEvent {
                                position: from + (to - from) * part,
                                pressed_button: Some(button),
                                ..Default::default()
                            }));
                        }
                    }
                    events.push(PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position: to,
                        click_count,
                        modifiers,
                        ..Default::default()
                    }));
                };
                match kind {
                    "point" => press(place(0), place(0), 0),
                    "click" | "tap" | "pick" | "menu" => press(place(0), place(0), 1),
                    "twice" => {
                        press(place(0), place(0), 1);
                        press(place(0), place(0), 2);
                    }
                    "drag" => press(place(0), place(2), 1),
                    "wait" => {
                        let time = Duration::from_millis(value.parse()?);
                        executor.timer(time).await;
                    }
                    "shot" => {
                        let image =
                            cx.update_window(window, |_, window, _| window.render_to_image())??;
                        image.save(path.join(format!("{value}.png")))?;
                    }
                    "keys" => {
                        let key = match value {
                            // By itself, for the letters of the ribbon.
                            "alt" => Keystroke {
                                key: value.into(),
                                ..Default::default()
                            },
                            _ => Keystroke::parse(value)
                                .map_err(|error| std::io::Error::other(error.to_string()))?,
                        };
                        cx.update_window(window, |_, window, cx| {
                            window.dispatch_keystroke(key, cx)
                        })?;
                    }
                    "type" => {
                        for letter in value.chars() {
                            let key = Keystroke {
                                key: letter.to_lowercase().to_string(),
                                key_char: Some(letter.to_string()),
                                ..Default::default()
                            };
                            cx.update_window(window, |_, window, cx| {
                                window.dispatch_keystroke(key, cx)
                            })?;
                        }
                    }
                    _ => {
                        let action = cx.update(|cx| cx.build_action(value, None))?;
                        cx.update_window(window, |_, window, cx| {
                            window.dispatch_action(action, cx)
                        })?;
                    }
                }
                for event in events {
                    cx.update_window(window, |_, window, cx| {
                        window.dispatch_event(event, cx);
                        window.refresh();
                        window.draw(cx).clear(cx);
                    })?;
                }
                for frame in 0..if kind == "tap" { 24 } else { 0 } {
                    executor.timer(Duration::from_millis(4)).await;
                    let image = cx.update_window(window, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        window.render_to_image()
                    })??;
                    image.save(path.join(format!("frame-{frame:02}.png")))?;
                }
                eprintln!("{step}");
                draw(cx).await?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            eprintln!("PDF capture: {error:#}");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}
