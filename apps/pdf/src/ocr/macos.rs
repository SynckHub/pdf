//! Vision bindings for the selectors used here. All Vision objects stay on the worker thread.
use objc2::{
    msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
    sel,
};
use objc2_core_foundation::{CFData, CGRect};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSRange, NSString};
use pdfcraft_engine::ocr::{Line, OcrImage, Word};

use super::{
    Error, language_index,
    queue::{Attempt, AttemptError},
};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

#[derive(Default)]
pub(super) struct Native {
    request: Option<Request>,
}

struct Request {
    language: Option<String>,
    native: Retained<AnyObject>,
}

impl Native {
    pub(super) fn recognize(
        &mut self,
        image: &OcrImage,
        language: Option<&str>,
        attempt: Attempt,
    ) -> Result<Vec<Line>, AttemptError> {
        autoreleasepool(|_| {
            let handler_class = AnyClass::get(c"VNImageRequestHandler")
                .ok_or_else(|| Error::Platform("VNImageRequestHandler".into()))?;
            let data = CFData::from_bytes(image.rgba());
            let provider = CGDataProvider::with_cf_data(Some(&data));
            let color_space = CGColorSpace::new_device_rgb();
            let (width, height) = (image.width() as usize, image.height() as usize);
            // SAFETY: OcrImage validates the RGBA length. The provider owns the bytes and
            // the null decode array asks Core Graphics to use its default.
            let cg_image = unsafe {
                CGImage::new(
                    width,
                    height,
                    8,
                    32,
                    width * 4,
                    color_space.as_deref(),
                    CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0),
                    provider.as_deref(),
                    std::ptr::null(),
                    false,
                    CGColorRenderingIntent::RenderingIntentDefault,
                )
            }
            .ok_or_else(|| Error::Platform("CGImageCreate".into()))?;

            // SAFETY: these selectors and type encodings come from the Vision SDK headers.
            // A handler retains its image. Only the OCR thread accesses its requests.
            unsafe {
                let options = NSDictionary::<NSString, AnyObject>::new();
                let reuse = attempt == Attempt::Normal;
                let request = match self.request.take() {
                    Some(request) if reuse && request.language.as_deref() == language => request,
                    _ => Request::new(language)?,
                };
                let handler: Allocated<AnyObject> = msg_send![handler_class, alloc];
                let handler: Retained<AnyObject> =
                    msg_send![handler, initWithCGImage: &*cg_image, options: &*options];
                let requests = NSArray::from_slice(&[&*request.native]);
                let result: Result<(), Retained<NSError>> =
                    msg_send![&handler, performRequests: &*requests, error: _];
                result.map_err(native_error)?;
                let results: Option<Retained<NSArray<AnyObject>>> =
                    msg_send![&request.native, results];
                let lines = results
                    .iter()
                    .flat_map(|observations| observations.iter())
                    .filter_map(|observation| read_line(&observation, image))
                    .collect();
                if reuse {
                    self.request = Some(request);
                }
                Ok(lines)
            }
        })
    }
}

impl Request {
    fn new(language: Option<&str>) -> Result<Self, AttemptError> {
        let class = AnyClass::get(c"VNRecognizeTextRequest")
            .ok_or_else(|| Error::Platform("VNRecognizeTextRequest".into()))?;
        // SAFETY: the selectors and type encodings come from the Vision SDK headers.
        let native = unsafe {
            let request: Retained<AnyObject> = msg_send![class, new];
            let _: () = msg_send![&request, setRecognitionLevel: 0isize]; // Accurate
            let _: () = msg_send![&request, setUsesLanguageCorrection: Bool::YES];
            if let Some(tag) = language {
                let available: Result<Retained<NSArray<NSString>>, Retained<NSError>> = if class
                    .responds_to(sel!(supportedRecognitionLanguagesAndReturnError:))
                {
                    msg_send![&request, supportedRecognitionLanguagesAndReturnError: _]
                } else {
                    let revision: usize = msg_send![&request, revision];
                    msg_send![class, supportedRecognitionLanguagesForTextRecognitionLevel: 0isize, revision: revision, error: _]
                };
                let available = available.map_err(native_error)?;
                let tags: Vec<_> = available.iter().map(|locale| locale.to_string()).collect();
                let index =
                    language_index(&tags, tag).ok_or_else(|| Error::Language(tag.to_owned()))?;
                let locales = NSArray::from_slice(&[&*available.objectAtIndex(index)]);
                let _: () = msg_send![&request, setRecognitionLanguages: &*locales];
            } else if class.responds_to(sel!(setAutomaticallyDetectsLanguage:)) {
                let _: () = msg_send![&request, setAutomaticallyDetectsLanguage: Bool::YES];
            }
            request
        };
        Ok(Self {
            language: language.map(str::to_owned),
            native,
        })
    }
}

fn is_model_error(error: &NSError) -> bool {
    // This startup failure has been observed to clear on a subsequent request.
    // It isn't part of Vision's documented VNErrorCode enum.
    // On arm64, Swift's NSError bridge can expose isEqual: with a different
    // BOOL encoding than objc2 expects. Compare the domain as Rust text.
    error.code() == 1 && error.domain().to_string() == "TextRecognition.CRImageReaderError"
}

fn native_error(error: Retained<NSError>) -> AttemptError {
    let detail = format!("{error:?}");
    if is_model_error(&error) {
        AttemptError::Transient(detail)
    } else {
        Error::Platform(detail).into()
    }
}

fn read_line(observation: &AnyObject, image: &OcrImage) -> Option<Line> {
    let (width, height) = (image.width() as f32, image.height() as f32);
    // SAFETY: Vision returns VNRecognizedTextObservation objects. A candidate and its
    // range observations remain retained throughout extraction.
    unsafe {
        let candidates: Retained<NSArray<AnyObject>> =
            msg_send![observation, topCandidates: 1usize];
        let candidate = candidates.firstObject()?;
        let text: Retained<NSString> = msg_send![&candidate, string];
        let text = text.to_string();
        // Vision reports confidence for the recognized line candidate.
        let confidence: f32 = msg_send![&candidate, confidence];
        let mut rest = text.as_str();
        let mut utf16 = 0;
        let mut words = Vec::new();
        for token in text.split_whitespace() {
            let start = rest
                .find(token)
                .expect("token is from the remaining string");
            let length = token.encode_utf16().count();
            utf16 += rest[..start].encode_utf16().count();
            let range = NSRange::new(utf16, length);
            utf16 += length;
            rest = &rest[start + token.len()..];
            let bounds: Result<Retained<AnyObject>, Retained<NSError>> =
                msg_send![&candidate, boundingBoxForRange: range, error: _];
            if let Ok(bounds) = bounds {
                let box_: CGRect = msg_send![&bounds, boundingBox];
                let min = box_.min();
                let max = box_.max();
                // Vision uses a normalized bottom-left origin. PdfCraft uses raster pixels.
                let rect = [
                    min.x as f32 * width,
                    (1. - max.y as f32) * height,
                    max.x as f32 * width,
                    (1. - min.y as f32) * height,
                ];
                words.push(
                    Word::new(token, trim_blank_rows(image, rect), "vision")
                        .with_confidence(confidence * 100.),
                );
            }
        }
        Some(Line { words })
    }
}

// Vision's range bounds can include vertical padding from the line. PdfCraft's
// Helvetica writer expects the ink height, and expands it into a selectable em box.
// Trim uniform edge rows when the raster provides a clear ink span. Low contrast
// text and boxes too tight to distinguish foreground from paper keep Vision's bounds.
fn trim_blank_rows(image: &OcrImage, mut rect: [f32; 4]) -> [f32; 4] {
    let [left, top, right, bottom] = rect;
    let x = left.floor().max(0.) as i64..(right.ceil() as i64).min(i64::from(image.width()));
    let mut y = top.floor().max(0.) as i64..(bottom.ceil() as i64).min(i64::from(image.height()));
    let image_rows = y.end - y.start;
    let has_ink = |row| {
        let (mut darkest, mut brightest) = (u8::MAX, u8::MIN);
        x.clone()
            .filter_map(|column| image.gray(column, row))
            .any(|sample| {
                darkest = darkest.min(sample);
                brightest = brightest.max(sample);
                brightest - darkest >= 32
            })
    };
    if let Some(first) = y.find(|&row| has_ink(row)) {
        let last = y.rfind(|&row| has_ink(row)).unwrap_or(first);
        if last - first + 1 >= image_rows / 2 {
            rect[1] = top.max(first as f32);
            rect[3] = bottom.min((last + 1) as f32);
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::{NSError, NSString, OcrImage, is_model_error, trim_blank_rows};

    #[test]
    fn model_recovery_matches_the_vision_error_domain_and_code() {
        let matches = |domain, code| {
            // SAFETY: userInfo is absent and the domain lives through the call.
            let error = unsafe {
                NSError::errorWithDomain_code_userInfo(&NSString::from_str(domain), code, None)
            };
            is_model_error(&error)
        };
        assert!(matches("TextRecognition.CRImageReaderError", 1));
        assert!(!matches("TextRecognition.CRImageReaderError", 2));
        assert!(!matches("VNErrorDomain", 1));
    }

    #[test]
    fn vision_range_padding_trims_to_contrasting_rows() {
        let mut pixels = vec![255; 8 * 12 * 4];
        for row in 2..9 {
            let first = (row * 8 + 2) * 4;
            pixels[first..first + 16].fill(0);
        }
        let image = OcrImage::new(8, 12, pixels).unwrap();
        assert_eq!(trim_blank_rows(&image, [0., 0., 8., 12.]), [0., 2., 8., 9.]);
        // A tight box inside a stroke has no paper-to-ink transition.
        assert_eq!(
            trim_blank_rows(&image, [3., 1., 5., 10.]),
            [3., 1., 5., 10.]
        );
    }
}
