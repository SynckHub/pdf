//! Headless raster and text probe for the PDF in `PDF_FIDELITY_INPUT`.
use std::{env, fs, path::PathBuf, sync::Arc};

use pdfcraft_engine::Session;
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};
use serde_json::json;

#[test]
#[ignore = "set PDF_FIDELITY_INPUT and PDF_FIDELITY_OUTPUT for a disposable corpus run"]
fn legal_fidelity_render() {
    let source = PathBuf::from(env::var_os("PDF_FIDELITY_INPUT").unwrap());
    let output = PathBuf::from(env::var_os("PDF_FIDELITY_OUTPUT").unwrap());
    fs::create_dir_all(&output).unwrap();
    let mut session = Session::new();
    session.set_javascript(false);
    let id = session
        .open(
            "fixture.pdf",
            None,
            Arc::new(fs::read(source).unwrap()),
            None,
        )
        .unwrap();
    let document = session.get(id).unwrap();
    if let Some(reason) = &document.read_only_reason {
        eprintln!("READONLY\t{reason}");
    }
    fs::write(output.join("display.pdf"), document.display.as_slice()).unwrap();
    let mut renderer =
        PageRenderer::new(document.display.clone(), session.render_config(id).unwrap());
    let text_only = env::var_os("PDF_FIDELITY_TEXT_ONLY").is_some();
    for page in 0..document.info.pages.len() {
        let raster = (!text_only).then(|| {
            renderer.render(RenderRequest {
                page,
                scale: 2.,
                ..Default::default()
            })
        });
        if let Some(raster) = raster.as_ref().filter(|r| r.error.is_none()) {
            fs::write(output.join(format!("{page}.rgba")), raster.rgba.as_ref()).unwrap();
        }
        let text = renderer.render(RenderRequest {
            page,
            kind: RequestKind::Text,
            scale: 1.,
            ..Default::default()
        });
        let (plain, glyphs, truncated) = text.text.as_ref().map_or_else(
            || (String::new(), Vec::new(), false),
            |text| {
                let glyphs = text
                    .glyphs
                    .iter()
                    .zip(&text.line_of)
                    .map(|(glyph, line)| json!([glyph.text, glyph.rect, glyph.direction, line]))
                    .collect();
                (text.plain_text(), glyphs, text.truncated)
            },
        );
        let metadata = json!({
            "width": raster.as_ref().map(|r| r.width),
            "height": raster.as_ref().map(|r| r.height),
            "error": raster.as_ref().and_then(|r| r.error.as_ref()),
            "warnings": raster.as_ref().map(|r| format!("{:?}", r.warnings)),
            "text_error": text.error,
            "text": plain,
            "glyphs": glyphs,
            "truncated": truncated,
        });
        fs::write(output.join(format!("{page}.json")), metadata.to_string()).unwrap();
    }
}
