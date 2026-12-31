use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    sync::Arc,
};

use pdfcraft_engine::Session;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OraclePage {
    page: usize,
    unlocated_lines: usize,
    probes: Vec<Probe>,
}

#[derive(Deserialize, Serialize)]
struct Probe {
    kind: String,
    points: Vec<[f32; 2]>,
    reference: Option<Vec<String>>,
    query: Option<String>,
    bounds: Option<Vec<[f32; 4]>>,
}

#[derive(Serialize)]
struct PageReport {
    page: usize,
    glyph_sha256: String,
    unlocated_lines: usize,
    totals: BTreeMap<String, usize>,
    differences: Vec<Difference>,
}

#[derive(Serialize)]
struct Difference {
    index: usize,
    #[serde(flatten)]
    probe: Probe,
    ours: Vec<String>,
    ours_bounds: Vec<[f32; 4]>,
    locations_agree: bool,
}

#[test]
#[ignore = "compares with the text that PDFKit of macOS selects, in files that the environment names"]
fn pdfkit_selection_differential() {
    let path = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let file = path("FOLIO_SELECTION_PDF");
    let oracle = BufReader::new(File::open(path("FOLIO_SELECTION_PDFKIT")).unwrap());
    let mut output = BufWriter::new(File::create(path("FOLIO_SELECTION_READER")).unwrap());
    let capture = std::env::var_os("FOLIO_SELECTION_CAPTURE").is_some();
    let display = Arc::new(fs::read(&file).unwrap());
    let mut session = Session::new();
    session.set_javascript(false);
    let id = session
        .open(
            file.file_name().unwrap().to_str().unwrap(),
            None,
            display,
            None,
        )
        .unwrap();
    let doc = session.get(id).unwrap();
    let mut renderer = PageRenderer::new(doc.display.clone(), session.render_config(id).unwrap());

    for row in oracle.lines() {
        let OraclePage {
            page,
            unlocated_lines,
            probes,
        } = serde_json::from_str(&row.unwrap()).unwrap();
        let info = &doc.info.pages[page];
        let text = renderer.render(text_request(page)).text.unwrap();
        assert!(!text.truncated, "truncated text on page {}", page + 1);
        let point = |glyph| TextPoint { page, glyph };
        let mut hits = HashMap::new();
        let mut hit = |[x, y]: [f32; 2]| {
            *hits.entry((x.to_bits(), y.to_bits())).or_insert_with(|| {
                let [x, y] = info.user_to_view(x, y);
                text.nearest(x, y)
            })
        };
        let from_view = |[x0, y0, x1, y1]: [f32; 4]| {
            let [a, b] = info.view_to_user(x0, y0);
            let [c, d] = info.view_to_user(x1, y1);
            [a.min(c), b.min(d), a.max(c), b.max(d)]
        };
        let mut totals = BTreeMap::new();
        let mut differences = Vec::new();

        for (index, probe) in probes.into_iter().enumerate() {
            *totals.entry(probe.kind.clone()).or_insert(0) += 1;
            let mut ours_bounds = Vec::new();
            let ours = if let Some(query) = &probe.query {
                text.find_opts(query, true, false)
                    .into_iter()
                    .filter_map(|hit| {
                        let rect = text.line_rects(hit.clone()).into_iter().reduce(|a, b| {
                            [
                                a[0].min(b[0]),
                                a[1].min(b[1]),
                                a[2].max(b[2]),
                                a[3].max(b[3]),
                            ]
                        })?;
                        ours_bounds.push(from_view(rect));
                        Some(text.text_of(hit))
                    })
                    .collect()
            } else {
                let selection = match probe.points.as_slice() {
                    [] => Some(TextSelection::new(point(0), point(usize::MAX))),
                    [a] => hit(*a).map(|i| {
                        let count = if probe.kind == "double-click" { 2 } else { 3 };
                        TextSelection::click(page, i, count, &text)
                    }),
                    [a, b] => hit(*a)
                        .zip(hit(*b))
                        .map(|(i, j)| TextSelection::click(page, i, 1, &text).extend(point(j))),
                    _ => unreachable!(),
                };
                vec![selection.map_or_else(String::new, |selection| {
                    if capture {
                        ours_bounds.extend(
                            text.line_rects(selection.glyphs(page, &text))
                                .into_iter()
                                .map(from_view),
                        );
                    }
                    let copied = selection.copy_page(page, &text).unwrap_or_default();
                    if probe.points.is_empty() {
                        assert_eq!(copied, selection.copy(&mut renderer).unwrap());
                    }
                    assert_eq!(copied, text.text_of(selection.glyphs(page, &text)));
                    copied
                })]
            };

            let locations_agree = probe.bounds.as_ref().is_none_or(|reference| {
                reference.len() == ours_bounds.len()
                    && reference.iter().zip(&ours_bounds).all(|(a, b)| {
                        let x = a[0].midpoint(a[2]);
                        let y = a[1].midpoint(a[3]);
                        (b[0]..=b[2]).contains(&x) && (b[1]..=b[3]).contains(&y)
                    })
            });
            if capture || Some(&ours) != probe.reference.as_ref() || !locations_agree {
                differences.push(Difference {
                    index,
                    probe,
                    ours,
                    ours_bounds,
                    locations_agree,
                });
            }
        }

        // Include glyph order, positions, lines and reconstructed spacing.
        let glyph_sha256 = Sha256::digest(format!("{text:?}").as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        serde_json::to_writer(
            &mut output,
            &PageReport {
                page,
                glyph_sha256,
                unlocated_lines,
                totals,
                differences,
            },
        )
        .unwrap();
        writeln!(output).unwrap();
    }
    output.flush().unwrap();
}
