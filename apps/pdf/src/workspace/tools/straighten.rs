//! Turns the pages of a scan that went through crooked. The picture stays as
//! it is, and the page draws it turned.

use pdfcraft_cos::{Dict, Document, Object, SaveOptions, Stream, write_full};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest};

use super::{make::Made, *};

/// The longest side a page is looked at with, in pixels.
const SIDE: f32 = 1100.;
/// More than this is no page that went through crooked.
const MOST: f32 = 6.;
/// Less than this nobody sees.
const LEAST: f32 = 0.15;

/// How many degrees the lines of a page fall to the right, when it has lines.
pub(super) fn slant(rgba: &[u8], width: usize, height: usize) -> Option<f32> {
    // The shadows at the edges of a scan have lines of their own.
    let (across, down) = (width / 20, height / 20);
    let mut ink = Vec::new();
    for y in down..height.saturating_sub(down) {
        for x in across..width.saturating_sub(across) {
            let at = (y * width + x) * 4;
            let [r, g, b, ..] = rgba.get(at..at + 4)? else {
                return None;
            };
            if u32::from(*r) + u32::from(*g) + u32::from(*b) < 3 * 128 {
                ink.push((x as f32, y as f32));
            }
        }
    }
    // An empty page, or a picture.
    let area = width * height;
    if ink.len() < area / 1000 || ink.len() > area / 3 {
        return None;
    }
    // Lines that are level leave the rows between them empty: the ink of a row
    // is then most unlike that of the next.
    let reach = (width as f32 * MOST.to_radians().tan()).ceil();
    let mut rows = vec![0_i64; height + 2 * reach as usize + 2];
    let mut level = |degrees: f32| {
        rows.fill(0);
        let slope = degrees.to_radians().tan();
        for (x, y) in &ink {
            rows[(y - x * slope + reach) as usize] += 1;
        }
        let steps = rows.windows(2).map(|pair| (pair[1] - pair[0]).pow(2));
        steps.sum::<i64>() as f64
    };
    let mut best = |from: f32, step: f32, count: i32| {
        (-count..=count)
            .map(|at| from + at as f32 * step)
            .filter(|degrees| degrees.abs() < MOST)
            .map(|degrees| (degrees, level(degrees)))
            .max_by(|one, other| one.1.total_cmp(&other.1))
    };
    let (coarse, _) = best(0., 0.25, 24)?;
    let (degrees, score) = best(coarse, 0.05, 5)?;
    // At the end of what is looked at, it is not the lines that were found.
    let is_clear = degrees.abs() < MOST - 0.5 && score > 1.1 * level(0.);
    (is_clear && degrees.abs() >= LEAST).then_some(degrees)
}

/// The pages that draw pictures over most of them.
pub(super) fn scans(doc: &pdfcraft_engine::Document, pages: &[usize]) -> Vec<usize> {
    let covered = |page: usize| {
        let [left, bottom, right, top] = doc.info.pages[page].crop.map(f64::from);
        let area = (right - left) * (top - bottom);
        let pictures = doc.page_images(page).into_iter();
        let pictures = pictures.filter(|picture| !picture.is_form);
        let sum: f64 = pictures
            .map(|picture| {
                let [x0, y0, x1, y1] = picture.visible_rect.unwrap_or(picture.rect);
                (x1.min(right) - x0.max(left)).max(0.) * (y1.min(top) - y0.max(bottom)).max(0.)
            })
            .sum();
        sum >= area / 2.
    };
    pages
        .iter()
        .copied()
        .filter(|&page| covered(page))
        .collect()
}

/// Makes the lines of these pages level, and says how many it turned.
pub(super) fn straighten(
    bytes: &Arc<Vec<u8>>,
    password: Option<&str>,
    pages: &[usize],
    work: &make::Work,
) -> Made<Option<(Arc<Vec<u8>>, usize)>> {
    let config = RenderConfig {
        password: password.map(Arc::from),
        ..Default::default()
    };
    let mut renderer = PageRenderer::new(bytes.clone(), config);
    let mut document = Document::open_with_password(bytes.clone(), password)?;
    let all = pdfcraft_model::pages(&document);
    let mut turned = 0;
    for &page in pages {
        work.go_on()?;
        let Some(this) = all.get(page) else { continue };
        // What is written on a page would not turn with it.
        let marks = this
            .dict
            .get(b"Annots")
            .map(|marks| document.resolve(marks));
        if marks.is_some_and(|marks| marks.as_array().is_some_and(|marks| !marks.is_empty())) {
            continue;
        }
        let [left, bottom, right, top] = this.crop(&document);
        let side = (right - left).max(top - bottom).max(1.) as f32;
        let shot = renderer.render(RenderRequest {
            page,
            scale: SIDE / side,
            ..Default::default()
        });
        if shot.error.is_some() {
            continue;
        }
        let Some(degrees) = slant(&shot.rgba, shot.width as usize, shot.height as usize) else {
            continue;
        };
        let contents = match this.dict.get(b"Contents") {
            Some(Object::Array(parts)) => parts.clone(),
            Some(one @ Object::Ref(_)) => match &*document.resolve(one) {
                Object::Array(parts) => parts.clone(),
                _ => vec![one.clone()],
            },
            _ => continue,
        };
        let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
        let (x, y) = ((left + right) / 2., (bottom + top) / 2.);
        let turn = format!(
            "q\n{cos:.8} {sin:.8} {:.8} {cos:.8} {:.6} {:.6} cm\n",
            -sin,
            x - cos * x + sin * y,
            y - sin * x - cos * y
        );
        let mut stream = |text: &[u8]| {
            let stream = Stream::flate(Dict::new(), text);
            Object::Ref(document.add(Object::Stream(stream)))
        };
        let (before, after) = (stream(turn.as_bytes()), stream(b"\nQ\n"));
        let contents = [vec![before], contents, vec![after]].concat();
        document.update_dict(this.obj, |page| {
            page.set(b"Contents".to_vec(), Object::Array(contents));
        })?;
        turned += 1;
    }
    if turned == 0 {
        return Ok(None);
    }
    let bytes = Arc::new(write_full(&document, &SaveOptions::default())?);
    pdfcraft_render::check_pages(bytes.clone(), password, all.len())?;
    Ok(Some((bytes, turned)))
}
