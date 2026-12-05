use image::{ExtendedColorType, ImageEncoder};
use ofdrw::{DestinationInfo, OfdDocument, PageRgba};

fn rotate_rgba_cw(src: &PageRgba, quarter_turns: u8) -> PageRgba {
    let w = src.width as usize;
    let h = src.height as usize;
    match quarter_turns % 4 {
        0 => PageRgba {
            width: src.width,
            height: src.height,
            pixels: src.pixels.clone(),
        },
        1 => {
            // (x, y) -> (h - 1 - y, x)
            let nw = h;
            let nh = w;
            let mut out = vec![0u8; nw * nh * 4];
            for y in 0..h {
                for x in 0..w {
                    let nx = h - 1 - y;
                    let ny = x;
                    let s = (y * w + x) * 4;
                    let d = (ny * nw + nx) * 4;
                    out[d..d + 4].copy_from_slice(&src.pixels[s..s + 4]);
                }
            }
            PageRgba {
                width: nw as u32,
                height: nh as u32,
                pixels: out,
            }
        }
        2 => {
            // (x, y) -> (w - 1 - x, h - 1 - y)
            let mut out = vec![0u8; w * h * 4];
            for y in 0..h {
                for x in 0..w {
                    let nx = w - 1 - x;
                    let ny = h - 1 - y;
                    let s = (y * w + x) * 4;
                    let d = (ny * w + nx) * 4;
                    out[d..d + 4].copy_from_slice(&src.pixels[s..s + 4]);
                }
            }
            PageRgba {
                width: src.width,
                height: src.height,
                pixels: out,
            }
        }
        _ => {
            // 270 deg CW (90 deg CCW): (x, y) -> (y, w - 1 - x)
            let nw = h;
            let nh = w;
            let mut out = vec![0u8; nw * nh * 4];
            for y in 0..h {
                for x in 0..w {
                    let nx = y;
                    let ny = w - 1 - x;
                    let s = (y * w + x) * 4;
                    let d = (ny * nw + nx) * 4;
                    out[d..d + 4].copy_from_slice(&src.pixels[s..s + 4]);
                }
            }
            PageRgba {
                width: nw as u32,
                height: nh as u32,
                pixels: out,
            }
        }
    }
}

fn assert_rgba_similar(actual: &PageRgba, expected: &PageRgba, context: &str) {
    assert_eq!(
        (actual.width, actual.height),
        (expected.width, expected.height),
        "{context}: dimensions mismatch"
    );
    let total_pixels = (actual.width as usize) * (actual.height as usize);
    let mut sum_abs_diff = 0u64;
    let mut strong_diff_pixels = 0usize;
    for (a, e) in actual
        .pixels
        .chunks_exact(4)
        .zip(expected.pixels.chunks_exact(4))
    {
        let mut pixel_max = 0u8;
        for c in 0..4 {
            let d = a[c].abs_diff(e[c]);
            sum_abs_diff += u64::from(d);
            pixel_max = pixel_max.max(d);
        }
        if pixel_max > 16 {
            strong_diff_pixels += 1;
        }
    }
    let mean_channel_diff = sum_abs_diff as f64 / (total_pixels as f64 * 4.0);
    let strong_ratio = strong_diff_pixels as f64 / total_pixels as f64;
    assert!(
        mean_channel_diff < 1.0 && strong_ratio < 0.015,
        "{context}: mean_channel_diff={mean_channel_diff:.4}, strong_diff_ratio={strong_ratio:.4}"
    );
}

fn build_asymmetric_page() -> OfdDocument {
    // 2x2 distinct colored PNG: TL=red, TR=green, BL=blue, BR=yellow
    let mut png = Vec::new();
    let img_rgb: [u8; 12] = [
        240, 20, 20, // TL red
        20, 220, 20, // TR green
        20, 40, 240, // BL blue
        240, 220, 20, // BR yellow
    ];
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&img_rgb, 2, 2, ExtendedColorType::Rgb8)
        .unwrap();

    let mut doc = OfdDocument::new();
    doc.add_image_page(&png, "PNG", 80.0, 120.0).unwrap();

    // Find the actual media ResourceID created by add_image_page.
    let page_path = doc.pages().unwrap()[0].path.clone();
    let orig_page_xml = std::str::from_utf8(doc.entry(&page_path).unwrap().unwrap())
        .unwrap()
        .to_owned();
    let res_id_start = orig_page_xml.find("ResourceID=\"").unwrap() + "ResourceID=\"".len();
    let res_id_end = orig_page_xml[res_id_start..].find('"').unwrap() + res_id_start;
    let res_id = &orig_page_xml[res_id_start..res_id_end];

    // Replace page content with asymmetric image, path, clipped path, and nested PageBlock.
    let page_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area>
    <ofd:PhysicalBox>0 0 80 120</ofd:PhysicalBox>
  </ofd:Area>
  <ofd:Content>
    <ofd:Layer ID="10">
      <ofd:ImageObject ID="11" Boundary="8 10 24 24" CTM="24 0 0 24 0 0" ResourceID="{res_id}"/>
      <ofd:PathObject ID="12" Boundary="44 12 26 18" Fill="true" Stroke="true" LineWidth="1.2">
        <ofd:FillColor Value="200 40 160"/>
        <ofd:StrokeColor Value="20 20 20"/>
        <ofd:AbbreviatedData>M 0 0 L 26 4 L 18 18 L 0 14 C</ofd:AbbreviatedData>
      </ofd:PathObject>
      <ofd:PathObject ID="13" Boundary="10 56 40 30" Fill="true" Stroke="false">
        <ofd:Clips>
          <ofd:Clip>
            <ofd:Area>
              <ofd:Path Boundary="4 4 20 18" Fill="true" Stroke="false">
                <ofd:AbbreviatedData>M 0 0 L 20 0 L 20 18 L 0 18 C</ofd:AbbreviatedData>
              </ofd:Path>
            </ofd:Area>
          </ofd:Clip>
        </ofd:Clips>
        <ofd:FillColor Value="0 150 180"/>
        <ofd:AbbreviatedData>M 0 0 L 40 0 L 40 30 L 0 30 C</ofd:AbbreviatedData>
      </ofd:PathObject>
      <ofd:PageBlock ID="14">
        <ofd:PathObject ID="15" Boundary="48 92 22 18" Fill="true" Stroke="false">
          <ofd:FillColor Value="230 120 0"/>
          <ofd:AbbreviatedData>M 0 18 L 11 0 L 22 18 C</ofd:AbbreviatedData>
        </ofd:PathObject>
      </ofd:PageBlock>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
    );
    doc.set_entry(&page_path, page_xml.into_bytes()).unwrap();

    // Update Document.xml MaxUnitID to cover our handcrafted object IDs.
    let doc_xml = std::str::from_utf8(doc.entry("Doc_0/Document.xml").unwrap().unwrap())
        .unwrap()
        .to_owned();
    let max_start = doc_xml.find("<ofd:MaxUnitID>").unwrap() + "<ofd:MaxUnitID>".len();
    let max_end = doc_xml[max_start..].find("</ofd:MaxUnitID>").unwrap() + max_start;
    let mut updated_doc_xml = doc_xml;
    updated_doc_xml.replace_range(max_start..max_end, "20");
    doc.set_entry("Doc_0/Document.xml", updated_doc_xml.into_bytes())
        .unwrap();

    // Add a visible path annotation AND a URI link annotation in the bottom-left area.
    doc.add_path_annotation(
        0,
        "M 0 0 L 20 6 L 0 12 C",
        [6.0, 96.0, 20.0, 12.0],
        ofdrw::PathStyle::default(),
    )
    .unwrap();
    doc.add_uri_link_annotation(0, "https://example.org", [6.0, 96.0, 20.0, 12.0])
        .unwrap();

    // Reload cleanly from bytes to verify serialization round-trip.
    let reloaded = OfdDocument::from_bytes(&doc.to_bytes().unwrap()).unwrap();
    assert!(
        reloaded.validate_references().unwrap().is_empty(),
        "fixture invalid: {:?}",
        reloaded.validate_references().unwrap()
    );
    reloaded
}

#[test]
fn rigid_rotation_matches_rotated_reference_pixels_for_all_quarter_turns() {
    let base = build_asymmetric_page();
    let base_rgba = base.page_rgba(0, 72.0).unwrap();

    for (deg, turns, expected_box) in [
        (90, 1u8, [0.0, 0.0, 120.0, 80.0]),
        (180, 2u8, [0.0, 0.0, 80.0, 120.0]),
        (270, 3u8, [0.0, 0.0, 120.0, 80.0]),
        (-90, 3u8, [0.0, 0.0, 120.0, 80.0]),
    ] {
        let mut rotated = base.clone();
        rotated.rotate_page(0, deg).unwrap();
        let reloaded = OfdDocument::from_bytes(&rotated.to_bytes().unwrap()).unwrap();
        let issues = reloaded.validate_references().unwrap();
        assert!(issues.is_empty(), "validate_references issues: {issues:?}");
        assert_eq!(reloaded.pages().unwrap()[0].physical_box, Some(expected_box));

        let actual = reloaded.page_rgba(0, 72.0).unwrap();
        let expected = rotate_rgba_cw(&base_rgba, turns);
        assert_rgba_similar(&actual, &expected, &format!("rotate {deg} deg"));

        // Also ensure PDF export succeeds after rotation.
        let pdf = reloaded.to_pdf().unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }

    // Rotating 90 degrees four times returns to the original orientation & pixels.
    let mut full_turn = base.clone();
    for _ in 0..4 {
        full_turn.rotate_page(0, 90).unwrap();
    }
    let full_rgba = full_turn.page_rgba(0, 72.0).unwrap();
    assert_rgba_similar(&full_rgba, &base_rgba, "4x90 full turn");
}

#[test]
fn rotating_page_with_text_keeps_upright_text_rotated_as_rigid_canvas() {
    let mut doc = OfdDocument::new();
    doc.add_text_page("OFD 旋转测试 ABC", 80.0, 120.0).unwrap();
    let orig_rgba = doc.page_rgba(0, 96.0).unwrap();

    doc.rotate_page(0, 90).unwrap();
    let issues = doc.validate_references().unwrap();
    assert!(issues.is_empty(), "validate_references issues: {issues:?}");
    assert_eq!(doc.pages().unwrap()[0].physical_box, Some([0.0, 0.0, 120.0, 80.0]));

    let rot_rgba = doc.page_rgba(0, 96.0).unwrap();
    let expected = rotate_rgba_cw(&orig_rgba, 1);
    assert_rgba_similar(&rot_rgba, &expected, "text page 90 deg");
}

#[test]
fn rotating_one_page_clones_shared_template_without_affecting_other_pages() {
    let mut png = Vec::new();
    let rgb = [220u8, 40, 40, 40, 40, 220, 40, 200, 40, 220, 200, 40];
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&rgb, 2, 2, ExtendedColorType::Rgb8)
        .unwrap();

    let mut doc = OfdDocument::new();
    doc.add_image_page(&png, "PNG", 80.0, 120.0).unwrap();
    doc.add_blank_page(80.0, 120.0).unwrap();
    doc.promote_page_to_template(0, &[1], "Background").unwrap();

    let p0_before = doc.page_rgba(0, 48.0).unwrap();
    let p1_before = doc.page_rgba(1, 48.0).unwrap();

    // Rotate only page 0; page 1 must remain untouched.
    doc.rotate_page(0, 90).unwrap();
    let issues = doc.validate_references().unwrap();
    assert!(issues.is_empty(), "validate_references issues: {issues:?}");

    let p0_after = doc.page_rgba(0, 48.0).unwrap();
    let p1_after = doc.page_rgba(1, 48.0).unwrap();

    assert_rgba_similar(&p0_after, &rotate_rgba_cw(&p0_before, 1), "shared template page 0");
    assert_eq!(p1_after.width, p1_before.width);
    assert_eq!(p1_after.height, p1_before.height);
    assert_eq!(p1_after.pixels, p1_before.pixels);
}

#[test]
fn rotation_updates_destinations_and_rejects_invalid_angles() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(80.0, 120.0).unwrap();
    let page_id = doc.pages().unwrap()[0].id.clone();

    doc.add_bookmark(
        0,
        "xyz",
        DestinationInfo {
            page_id: page_id.clone(),
            kind: "XYZ".into(),
            left: Some(10.0),
            top: Some(20.0),
            right: None,
            bottom: None,
            zoom: Some(1.0),
        },
    )
    .unwrap();
    doc.add_bookmark(
        0,
        "fith",
        DestinationInfo {
            page_id,
            kind: "FitH".into(),
            left: None,
            top: Some(30.0),
            right: None,
            bottom: None,
            zoom: None,
        },
    )
    .unwrap();

    assert!(doc.rotate_page(0, 45).is_err());

    doc.rotate_page(0, 90).unwrap();
    let bookmarks = doc.bookmarks().unwrap();
    // (10, 20) on 80x120 rotated 90 CW -> (120 - 20, 10) = (100, 10)
    assert_eq!(bookmarks[0].destination.kind, "XYZ");
    assert_eq!(bookmarks[0].destination.left, Some(100.0));
    assert_eq!(bookmarks[0].destination.top, Some(10.0));
    // FitH(30) on 80x120 rotated 90 CW -> FitV(120 - 30 = 90)
    assert_eq!(bookmarks[1].destination.kind, "FitV");
    assert_eq!(bookmarks[1].destination.left, Some(90.0));
    assert_eq!(bookmarks[1].destination.top, None);
}

#[test]
fn rotating_page_with_inherited_area_and_application_box_does_not_affect_sibling_pages() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(80.0, 120.0).unwrap();
    doc.add_blank_page(80.0, 120.0).unwrap();
    doc.set_document_page_area(
        0,
        ofdrw::PageArea {
            physical_box: [0.0, 0.0, 80.0, 120.0],
            application_box: Some([5.0, 10.0, 60.0, 90.0]),
            content_box: None,
            bleed_box: None,
        },
    )
    .unwrap();
    // Remove per-page <Area> from both pages so they inherit CommonData/PageArea.
    for page in doc.pages().unwrap() {
        let xml = std::str::from_utf8(doc.entry(&page.path).unwrap().unwrap())
            .unwrap()
            .to_owned();
        if let (Some(s), Some(e)) = (xml.find("<ofd:Area>"), xml.find("</ofd:Area>")) {
            let mut stripped = xml.clone();
            stripped.replace_range(s..e + "</ofd:Area>".len(), "");
            doc.set_entry(&page.path, stripped.into_bytes()).unwrap();
        }
    }

    doc.rotate_page(0, 90).unwrap();
    let issues = doc.validate_references().unwrap();
    assert!(issues.is_empty(), "validate_references issues: {issues:?}");

    let pages = doc.pages().unwrap();
    assert_eq!(pages[0].physical_box, Some([0.0, 0.0, 120.0, 80.0]));
    // [5, 10, 60, 90] on 80x120 rotated 90 CW -> [120 - (10+90), 5, 90, 60] = [20, 5, 90, 60]
    assert_eq!(pages[0].application_box, Some([20.0, 5.0, 90.0, 60.0]));
    // Sibling page 1 must keep the original document PageArea.
    assert_eq!(pages[1].physical_box, Some([0.0, 0.0, 80.0, 120.0]));
    assert_eq!(pages[1].application_box, Some([5.0, 10.0, 60.0, 90.0]));
}

#[test]
fn rotating_integrity_protected_document_is_rejected() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(80.0, 120.0).unwrap();
    doc.set_entry("OFDEntries.xml", b"<OFDEntries/>".to_vec())
        .unwrap();
    assert!(doc.rotate_page(0, 90).is_err());
}
