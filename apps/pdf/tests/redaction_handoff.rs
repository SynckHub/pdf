// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use lopdf::{Dictionary, Document, Object, Stream, decode_text_string, dictionary, text_string};
use pdfcraft_engine::{
    DocId, Edit, EditError, NewAnnotation, Session, Shape, SignOptions, Style, rect_quad,
    sign::{Certificate, DigitalId, Name, PrivateKey, Time},
};
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest};

const SECRET: &str = "Nightfall Ledger";
const PUBLIC: &str = "Public exhibit summary";
const HISTORY: &str = "SupersededKeywordsOnly";
const SIGNED: &str = "PriorCertificationOnly";

fn fixture(layer_on: bool) -> Vec<u8> {
    let mut pdf = Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let page = pdf.new_object_id();
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let resources = dictionary! { "Font" => dictionary! { "F1" => font } };
    let layer = pdf.add_object(dictionary! {
        "Type" => "OCG", "Name" => Object::string_literal(format!("{SECRET} LayerChannel")),
    });
    let mut content = Stream::new(
        Dictionary::new(),
        format!(
            "BT /F1 14 Tf 72 680 Td ({SECRET} PageChannel) Tj ET\n\
         BT /F1 14 Tf 72 600 Td ({PUBLIC}) Tj ET\n\
         BT /F1 14 Tf 3 Tr 72 500 Td ({SECRET} OcrChannel) Tj ET\n\
         /OC /Layer BDC BT /F1 14 Tf 72 450 Td ({SECRET} LayerPayload) Tj ET EMC"
        )
        .into_bytes(),
    );
    content.compress().unwrap();
    let content = pdf.add_object(content);
    let note = pdf.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Text",
        "Rect" => vec![480.into(), 520.into(), 502.into(), 542.into()],
        "Contents" => Object::string_literal(format!("{SECRET} CommentChannel")),
    });
    let appearance = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 270.into(), 24.into()],
            "Resources" => resources.clone(),
        },
        format!("BT /F1 14 Tf 4 5 Td ({SECRET} FormAppearance) Tj ET").into_bytes(),
    ));
    let widget = pdf.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx", "F" => 4,
        "P" => page, "T" => Object::string_literal("Field"),
        "V" => Object::string_literal(format!("{SECRET} FormValue")),
        "DV" => Object::string_literal(format!("{SECRET} DefaultValue")),
        "Rect" => vec![72.into(), 350.into(), 342.into(), 374.into()],
        "AP" => dictionary! { "N" => appearance },
    });
    let thumb_pixels = format!("{SECRET} ThumbnailPixels").into_bytes();
    let thumb = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "BitsPerComponent" => 8,
            "Width" => thumb_pixels.len() as i64, "Height" => 1, "ColorSpace" => "DeviceGray",
        },
        thumb_pixels,
    ));
    let mut resources = resources;
    resources.set("Properties", dictionary! { "Layer" => layer });
    pdf.set_object(
        page,
        dictionary! {
            "Type" => "Page", "Parent" => pages, "Resources" => resources, "Contents" => content,
            "Annots" => vec![Object::Reference(note), Object::Reference(widget)],
            "Thumb" => thumb,
        },
    );
    pdf.set_object(
        pages,
        dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        },
    );
    let outline = pdf.new_object_id();
    let item = pdf.add_object(dictionary! {
        "Title" => Object::string_literal(format!("{SECRET} BookmarkChannel")),
        "Parent" => outline, "Dest" => vec![page.into(), Object::Name(b"Fit".to_vec())],
    });
    pdf.set_object(
        outline,
        dictionary! { "Type" => "Outlines", "First" => item, "Last" => item, "Count" => 1 },
    );
    let mut attachment = Stream::new(
        dictionary! { "Type" => "EmbeddedFile" },
        format!("{SECRET} AttachmentPayload with enough content to exercise a compressed stream.")
            .into_bytes(),
    );
    attachment.compress().unwrap();
    let attachment = pdf.add_object(attachment);
    let filename = Object::string_literal(format!("{SECRET} AttachmentName.txt"));
    let file = pdf.add_object(dictionary! {
        "Type" => "Filespec", "F" => filename.clone(),
        "EF" => dictionary! { "F" => attachment },
    });
    let xmp = pdf.add_object(Stream::new(dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" dc:description="{SECRET} XmpChannel"/></rdf:RDF></x:xmpmeta>"#).into_bytes()));
    let info = pdf.add_object(dictionary! {
        "Title" => text_string(&format!("{SECRET} InfoChannel é")),
        "Keywords" => Object::string_literal(HISTORY),
    });
    let root = pdf.add_object(dictionary! {
        "Type" => "Catalog", "Pages" => pages, "Outlines" => outline, "Metadata" => xmp,
        "AcroForm" => dictionary! { "Fields" => vec![Object::Reference(widget)] },
        "Names" => dictionary! { "EmbeddedFiles" => dictionary! {
            "Names" => vec![filename, Object::Reference(file)],
        } },
        "AF" => vec![Object::Reference(file)],
        "OCProperties" => dictionary! {
            "OCGs" => vec![Object::Reference(layer)],
            "D" => dictionary! {
                "Name" => Object::string_literal(format!("{SECRET} LayerConfiguration")),
                "BaseState" => if layer_on { "ON" } else { "OFF" },
            },
        },
    });
    pdf.trailer.set("Root", root);
    pdf.trailer.set("Info", info);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

fn mark(session: &mut Session, id: DocId) {
    let shape = Shape::Redact {
        quads: vec![rect_quad([68., 673., 310., 701.])],
        overlay: format!("{SECRET} MarkOverlay"),
        look: Default::default(),
    };
    session
        .apply(
            id,
            Edit::AddAnnotation(NewAnnotation {
                page: 0,
                style: Style::default_for(&shape),
                shape,
                contents: String::new(),
                author: "Fixture author".into(),
            }),
        )
        .unwrap();
}

fn holds(bytes: &[u8], needle: &str) -> bool {
    bytes
        .windows(needle.len())
        .any(|part| part == needle.as_bytes())
}

fn object_holds(object: &Object, needle: &str) -> bool {
    match object {
        Object::Name(bytes) => holds(bytes, needle),
        Object::String(bytes, _) => {
            holds(bytes, needle)
                || decode_text_string(object).is_ok_and(|text| text.contains(needle))
        }
        Object::Array(array) => array.iter().any(|object| object_holds(object, needle)),
        Object::Dictionary(dict) => dict
            .iter()
            .any(|(key, object)| holds(key, needle) || object_holds(object, needle)),
        Object::Stream(stream) => {
            holds(&stream.get_plain_content().unwrap(), needle)
                || stream
                    .dict
                    .iter()
                    .any(|(key, object)| holds(key, needle) || object_holds(object, needle))
        }
        _ => false,
    }
}

fn decoded_holds(pdf: &Document, needle: &str) -> bool {
    pdf.objects
        .values()
        .any(|object| object_holds(object, needle))
}

#[test]
fn signed_handoff_drops_every_channel_and_burns_the_mark() {
    let mut session = Session::new().with_clock(|| 1_800_000_000);
    let source = session
        .open("Exhibit.pdf", None, Arc::new(fixture(false)), None)
        .unwrap();
    let key = PrivateKey::generate_p256().unwrap();
    let name = Name::build("Fixture signer", "", "", "", "");
    let certificate =
        Certificate::self_signed(&name, &key, Time::from_unix(1_577_836_800), 30, &[1]).unwrap();
    let signed = session
        .sign(
            source,
            &DigitalId {
                key,
                certificate,
                chain: Vec::new(),
                friendly_name: None,
            },
            SignOptions {
                reason: Some(SIGNED.into()),
                certify: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
    let id = session
        .open("Signed.pdf", None, signed.clone(), None)
        .unwrap();
    assert!(session.get(id).unwrap().is_signed());
    session
        .apply(
            id,
            Edit::SetInfo {
                key: "Keywords".into(),
                value: "Current keywords".into(),
            },
        )
        .unwrap();
    let updated = session.save_bytes(id).unwrap();
    assert!(updated.starts_with(signed.as_slice()));
    session.mark_saved(id, updated.clone(), None).unwrap();
    mark(&mut session, id);
    let pending = session.save_bytes(id).unwrap();
    assert!(pending.starts_with(updated.as_slice()));

    let before = Document::load_mem(&pending).unwrap();
    let channels = [
        ("page content", "PageChannel"),
        ("invisible OCR text", "OcrChannel"),
        ("optional layer name", "LayerChannel"),
        ("optional layer content", "LayerPayload"),
        ("optional layer configuration", "LayerConfiguration"),
        ("bookmark title", "BookmarkChannel"),
        ("attachment name", "AttachmentName"),
        ("attachment stream", "AttachmentPayload"),
        ("comment", "CommentChannel"),
        ("Info metadata", "InfoChannel"),
        ("XMP metadata", "XmpChannel"),
        ("form value", "FormValue"),
        ("form default value", "DefaultValue"),
        ("form appearance", "FormAppearance"),
        ("page thumbnail", "ThumbnailPixels"),
        ("pending mark overlay", "MarkOverlay"),
        ("signature", SIGNED),
    ];
    for (channel, token) in channels {
        assert!(decoded_holds(&before, token), "fixture lacks {channel}");
    }
    assert!(holds(&pending, HISTORY));
    assert!(!decoded_holds(&before, HISTORY));
    let before_text = before.extract_text(&[1]).unwrap();
    assert!(before_text.contains(&format!("{SECRET} PageChannel")));
    assert!(before_text.contains(&format!("{SECRET} OcrChannel")));

    assert!(matches!(
        session.apply(id, Edit::ApplyRedactions { pages: None }),
        Err(EditError::SignedRewrite(_))
    ));
    assert_eq!(session.get(id).unwrap().redaction_marks(), 1);
    let copy = session
        .redacted_copy(id, "Redacted.pdf".into(), None)
        .unwrap();
    assert_eq!(copy.marks, 1);
    assert_eq!(session.save_bytes(id).unwrap(), pending);
    assert!(session.get(id).unwrap().is_signed());
    assert_eq!(session.get(id).unwrap().redaction_marks(), 1);

    // Independent parser and font-based extraction, with no PdfCraft COS or renderer involved.
    let after = Document::load_mem(&copy.bytes).unwrap();
    let after_text = after.extract_text(&[1]).unwrap();
    assert!(after_text.contains(PUBLIC));
    assert!(!after_text.contains(SECRET));
    for (channel, token) in channels
        .into_iter()
        .chain([("previous revision", HISTORY), ("target text", SECRET)])
    {
        assert!(!holds(&copy.bytes, token), "raw bytes retain {channel}");
        assert!(
            !decoded_holds(&after, token),
            "decoded objects retain {channel}"
        );
    }
    assert!(!after.trailer.has(b"Prev"));
    assert!(!after.trailer.has(b"Info"));
    assert_eq!(
        copy.bytes
            .windows(b"startxref".len())
            .filter(|part| *part == b"startxref")
            .count(),
        1
    );
    assert!(!copy.bytes.starts_with(signed.as_slice()));
    let catalog = after.catalog().unwrap();
    for key in [
        b"AcroForm".as_slice(),
        b"Outlines",
        b"OCProperties",
        b"Names",
        b"Metadata",
        b"AF",
        b"Perms",
        b"DSS",
    ] {
        assert!(!catalog.has(key), "catalog retained {key:?}");
    }
    assert!(
        !after
            .get_dictionary(after.get_pages()[&1])
            .unwrap()
            .has(b"Annots")
    );

    let mut renderer = PageRenderer::new(copy.bytes, RenderConfig::default().on_screen());
    let page = renderer.render(RenderRequest {
        scale: 1.0,
        ..Default::default()
    });
    assert!(page.error.is_none(), "{:?}", page.error);
    let offset = ((100 * page.width + 75) * 4) as usize;
    assert_eq!(page.rgba[offset..offset + 4], [0, 0, 0, 255]);
}

#[test]
fn a_layer_that_cannot_be_removed_refuses_the_handoff() {
    let mut session = Session::new();
    let input = Arc::new(fixture(true));
    let id = session.open("Layers.pdf", None, input, None).unwrap();
    mark(&mut session, id);
    let err = session
        .redacted_copy(id, "Redacted.pdf".into(), None)
        .err()
        .unwrap();
    assert!(err.to_string().contains("optional content"), "{err}");
    assert_eq!(session.get(id).unwrap().redaction_marks(), 1);
}
