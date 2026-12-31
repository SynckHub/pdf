use pdfcraft_engine::ocr::{Line, OcrImage, Word};
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

use super::{Error, language_index};

struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        // SAFETY: balances initialization on this worker thread in Drop.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: the apartment is used and dropped on the initializing thread.
        unsafe { RoUninitialize() };
    }
}

impl From<windows::core::Error> for Error {
    fn from(error: windows::core::Error) -> Self {
        Self::Platform(error.to_string())
    }
}

#[derive(Default)]
pub(super) struct Native {
    engine: Option<(Option<String>, OcrEngine)>,
    // Drop the engine before uninitializing its apartment.
    apartment: Option<Apartment>,
}

impl Native {
    pub(super) fn recognize(
        &mut self,
        image: &OcrImage,
        language: Option<&str>,
    ) -> Result<Vec<Line>, Error> {
        if self.apartment.is_none() {
            self.apartment = Some(Apartment::enter()?);
        }
        let engine = match &self.engine {
            Some((tag, engine)) if tag.as_deref() == language => engine,
            _ => {
                let engine = create_engine(language)?;
                &self.engine.insert((language.map(str::to_owned), engine)).1
            }
        };
        recognize(engine, image)
    }
}

fn create_engine(language: Option<&str>) -> Result<OcrEngine, Error> {
    let Some(tag) = language else {
        return Ok(OcrEngine::TryCreateFromUserProfileLanguages()?);
    };
    let languages: Vec<Language> = OcrEngine::AvailableRecognizerLanguages()?
        .into_iter()
        .collect();
    let tags = languages
        .iter()
        .map(|language| Ok(language.LanguageTag()?.to_string_lossy()))
        .collect::<windows::core::Result<Vec<_>>>()?;
    let index = language_index(&tags, tag).ok_or_else(|| Error::Language(tag.into()))?;
    Ok(OcrEngine::TryCreateFromLanguage(&languages[index])?)
}

fn recognize(engine: &OcrEngine, image: &OcrImage) -> Result<Vec<Line>, Error> {
    let max = OcrEngine::MaxImageDimension()?;
    let (width, height) = (image.width(), image.height());
    let long = width.max(height);
    let resized;
    let (w, h, rgba) = if long > max {
        let w = (width * max / long).max(1);
        let h = (height * max / long).max(1);
        let source =
            image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, image.rgba())
                .expect("OcrImage has a validated pixel buffer");
        resized = image::imageops::resize(&source, w, h, image::imageops::FilterType::Triangle);
        (w, h, resized.as_raw().as_slice())
    } else {
        (width, height, image.rgba())
    };
    let mut bgra = rgba.to_vec();
    let (pixels, _) = bgra.as_chunks_mut::<4>();
    for pixel in pixels {
        pixel.swap(0, 2);
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bgra)?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Ignore,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let angle = result
        .TextAngle()
        .and_then(|angle| angle.Value())
        .unwrap_or_default();
    let (sin, cos) = (angle as f32).to_radians().sin_cos();
    let (cx, cy) = (w as f32 / 2., h as f32 / 2.);
    let (sx, sy) = (width as f32 / w as f32, height as f32 / h as f32);
    let mut lines = Vec::new();
    for line in result.Lines()? {
        let mut words = Vec::new();
        for word in line.Words()? {
            let rect = word.BoundingRect()?;
            let (left, top) = (rect.X, rect.Y);
            let (right, bottom) = (left + rect.Width, top + rect.Height);
            let mut bounds = [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ];
            // Windows supplies rectangles before TextAngle, a clockwise rotation
            // about the bitmap center. Return bounds in PdfCraft's original raster.
            for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
                let (x, y) = (x - cx, y - cy);
                let (x, y) = ((x * cos - y * sin + cx) * sx, (x * sin + y * cos + cy) * sy);
                bounds = [
                    bounds[0].min(x),
                    bounds[1].min(y),
                    bounds[2].max(x),
                    bounds[3].max(y),
                ];
            }
            // Windows.Media.Ocr exposes no confidence score.
            words.push(Word::new(
                word.Text()?.to_string_lossy(),
                bounds,
                "windows-ocr",
            ));
        }
        lines.push(Line { words });
    }
    Ok(lines)
}
