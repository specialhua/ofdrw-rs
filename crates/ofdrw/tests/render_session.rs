use ofdrw::{OfdDocument, OfdRenderSession, RenderSessionStats};
use std::sync::Arc;

fn assert_rgba_equal(doc: &OfdDocument, session: &OfdRenderSession, page_index: usize, dpi: f64) {
    let expected = doc.page_rgba(page_index, dpi).expect("doc page_rgba");
    let actual = session
        .page_rgba(page_index, dpi)
        .expect("session page_rgba");
    assert_eq!(actual.width, expected.width, "page {page_index} width mismatch");
    assert_eq!(
        actual.height, expected.height,
        "page {page_index} height mismatch"
    );
    assert_eq!(
        actual.pixels, expected.pixels,
        "page {page_index} pixel mismatch"
    );
}

#[test]
fn render_session_avoids_rescanning_pages_and_reparsing_multilayer_source() {
    let mut doc = OfdDocument::new();
    for i in 0..20 {
        doc.add_blank_page(100.0, 120.0).unwrap();
        let page_path = doc.pages().unwrap()[i].path.clone();
        // Give each page 3 distinct layers in the same Content.xml.
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ofd:Page xmlns:ofd=\"http://www.ofdspec.org/2016\">\
             <ofd:Area><ofd:PhysicalBox>0 0 100 120</ofd:PhysicalBox></ofd:Area>\
             <ofd:Content>\
               <ofd:Layer ID=\"{}\" Type=\"Background\">\
                 <ofd:PathObject ID=\"{}\" Boundary=\"5 5 90 110\" Fill=\"true\" Stroke=\"false\">\
                   <ofd:FillColor Value=\"230 240 250\"/>\
                   <ofd:AbbreviatedData>M 0 0 L 90 0 L 90 110 L 0 110 C</ofd:AbbreviatedData>\
                 </ofd:PathObject>\
               </ofd:Layer>\
               <ofd:Layer ID=\"{}\" Type=\"Body\">\
                 <ofd:PathObject ID=\"{}\" Boundary=\"10 10 40 20\" Fill=\"true\" Stroke=\"false\">\
                   <ofd:FillColor Value=\"{} 60 80\"/>\
                   <ofd:AbbreviatedData>M 0 0 L 40 0 L 40 20 L 0 20 C</ofd:AbbreviatedData>\
                 </ofd:PathObject>\
               </ofd:Layer>\
               <ofd:Layer ID=\"{}\" Type=\"Foreground\">\
                 <ofd:PathObject ID=\"{}\" Boundary=\"20 20 30 30\" Fill=\"false\" Stroke=\"true\" LineWidth=\"1\">\
                   <ofd:StrokeColor Value=\"20 120 40\"/>\
                   <ofd:AbbreviatedData>M 0 0 L 30 30</ofd:AbbreviatedData>\
                 </ofd:PathObject>\
               </ofd:Layer>\
             </ofd:Content>\
             </ofd:Page>",
            100 + i * 10,
            101 + i * 10,
            102 + i * 10,
            103 + i * 10,
            (i * 11) % 255,
            104 + i * 10,
            105 + i * 10,
        );
        doc.set_entry(&page_path, xml.into_bytes()).unwrap();
    }

    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    assert_eq!(session.pages().len(), 20);
    assert_eq!(
        session.stats(),
        RenderSessionStats {
            pages_scans: 1,
            source_xml_parses: 0,
            page_res_parses: 0,
        }
    );

    for page_idx in 0..20 {
        assert_rgba_equal(&doc, &session, page_idx, 72.0);
    }

    // 20 three-layer pages: still 1 page-table scan, exactly 1 XML parse per page, 0 PageRes parses.
    assert_eq!(
        session.stats(),
        RenderSessionStats {
            pages_scans: 1,
            source_xml_parses: 20,
            page_res_parses: 0,
        }
    );
}

#[test]
fn render_session_preserves_multibody_scope_mixed_areas_templates_and_pageres_overrides() {
    let mut doc = OfdDocument::new();
    for entry in doc
        .entry_names()
        .map(str::to_owned)
        .collect::<Vec<_>>()
    {
        doc.remove_entry(&entry).unwrap();
    }

    // Two document bodies that reuse identical Page IDs ("1", "2") and identical DrawParam ID ("50").
    doc.set_entry(
        "OFD.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:OFD xmlns:ofd="http://www.ofdspec.org/2016" Version="1.2" DocType="OFD">
  <ofd:DocBody>
    <ofd:DocInfo><ofd:DocID>body0</ofd:DocID></ofd:DocInfo>
    <ofd:DocRoot>Doc_0/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
  <ofd:DocBody>
    <ofd:DocInfo><ofd:DocID>body1</ofd:DocID></ofd:DocInfo>
    <ofd:DocRoot>Doc_1/Document.xml</ofd:DocRoot>
  </ofd:DocBody>
</ofd:OFD>"#
            .to_vec(),
    )
    .unwrap();

    // Doc_0: default area 80x100, template 100 (area 90x110), DrawParam 50 = RED.
    doc.set_entry(
        "Doc_0/Document.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:MaxUnitID>500</ofd:MaxUnitID>
    <ofd:PageArea><ofd:PhysicalBox>0 0 80 100</ofd:PhysicalBox></ofd:PageArea>
    <ofd:PublicRes>PublicRes.xml</ofd:PublicRes>
    <ofd:DocumentRes>DocumentRes.xml</ofd:DocumentRes>
    <ofd:TemplatePage ID="100" BaseLoc="Tpls/Tpl_0/Content.xml"/>
  </ofd:CommonData>
  <ofd:Pages>
    <ofd:Page ID="1" BaseLoc="Pages/Page_0/Content.xml"/>
    <ofd:Page ID="2" BaseLoc="Pages/Page_1/Content.xml"/>
  </ofd:Pages>
  <ofd:Annotations>Annots/Annotations.xml</ofd:Annotations>
</ofd:Document>"#
            .to_vec(),
    )
    .unwrap();

    doc.set_entry(
        "Doc_0/PublicRes.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:DrawParams>
    <ofd:DrawParam ID="50"><ofd:FillColor Value="20 20 20"/></ofd:DrawParam>
  </ofd:DrawParams>
</ofd:Res>"#
            .to_vec(),
    )
    .unwrap();

    // DocumentRes overrides PublicRes DrawParam 50 -> RED.
    doc.set_entry(
        "Doc_0/DocumentRes.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:DrawParams>
    <ofd:DrawParam ID="50"><ofd:FillColor Value="220 30 30"/></ofd:DrawParam>
  </ofd:DrawParams>
</ofd:Res>"#
            .to_vec(),
    )
    .unwrap();

    // Template 100 has area 90x110 and draws a background stripe.
    doc.set_entry(
        "Doc_0/Tpls/Tpl_0/Content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area><ofd:PhysicalBox>0 0 90 110</ofd:PhysicalBox></ofd:Area>
  <ofd:Content>
    <ofd:Layer ID="101" Type="Body">
      <ofd:PathObject ID="102" Boundary="0 0 90 25" Fill="true" Stroke="false">
        <ofd:FillColor Value="200 220 255"/>
        <ofd:AbbreviatedData>M 0 0 L 90 0 L 90 25 L 0 25 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
            .to_vec(),
    )
    .unwrap();

    // Doc_0 Page 1: inherits Template 100 area (90x110), uses DocumentRes DrawParam 50 (RED).
    doc.set_entry(
        "Doc_0/Pages/Page_0/Content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Template TemplateID="100" ZOrder="Background"/>
  <ofd:Content>
    <ofd:Layer ID="11" Type="Body">
      <ofd:PathObject ID="12" Boundary="10 30 40 40" Fill="true" Stroke="false" DrawParam="50">
        <ofd:AbbreviatedData>M 0 0 L 40 0 L 40 40 L 0 40 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
            .to_vec(),
    )
    .unwrap();

    // Doc_0 Page 2: explicit own area (120x60) + PageRes overriding DrawParam 50 -> GREEN.
    doc.set_entry(
        "Doc_0/Pages/Page_1/PageRes.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:DrawParams>
    <ofd:DrawParam ID="50"><ofd:FillColor Value="20 180 40"/></ofd:DrawParam>
  </ofd:DrawParams>
</ofd:Res>"#
            .to_vec(),
    )
    .unwrap();

    doc.set_entry(
        "Doc_0/Pages/Page_1/Content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area><ofd:PhysicalBox>0 0 120 60</ofd:PhysicalBox></ofd:Area>
  <ofd:PageRes>PageRes.xml</ofd:PageRes>
  <ofd:Content>
    <ofd:Layer ID="21" Type="Body">
      <ofd:PathObject ID="22" Boundary="10 10 50 40" Fill="true" Stroke="false" DrawParam="50">
        <ofd:AbbreviatedData>M 0 0 L 50 0 L 50 40 L 0 40 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
            .to_vec(),
    )
    .unwrap();

    // Annotation on Doc_0 Page 1 (ID="1") must NOT bleed onto Doc_1 Page 1 (also ID="1").
    doc.set_entry(
        "Doc_0/Annots/Annotations.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Annotations xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Page PageID="1"><ofd:FileLoc>Annot_0.xml</ofd:FileLoc></ofd:Page>
</ofd:Annotations>"#
            .to_vec(),
    )
    .unwrap();
    doc.set_entry(
        "Doc_0/Annots/Annot_0.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:PageAnnot xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Annot ID="301" Type="Stamp" Visible="true">
    <ofd:Appearance Boundary="50 50 25 25">
      <ofd:PathObject ID="302" Boundary="0 0 25 25" Fill="true" Stroke="false">
        <ofd:FillColor Value="240 160 10"/>
        <ofd:AbbreviatedData>M 0 0 L 25 0 L 25 25 L 0 25 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Appearance>
  </ofd:Annot>
</ofd:PageAnnot>"#
            .to_vec(),
    )
    .unwrap();

    // Doc_1: same Page ID="1", same DrawParam ID="50" -> BLUE, default area 70x90.
    doc.set_entry(
        "Doc_1/Document.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Document xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:CommonData>
    <ofd:MaxUnitID>500</ofd:MaxUnitID>
    <ofd:PageArea><ofd:PhysicalBox>0 0 70 90</ofd:PhysicalBox></ofd:PageArea>
    <ofd:DocumentRes>DocumentRes.xml</ofd:DocumentRes>
  </ofd:CommonData>
  <ofd:Pages>
    <ofd:Page ID="1" BaseLoc="Pages/Page_0/Content.xml"/>
  </ofd:Pages>
</ofd:Document>"#
            .to_vec(),
    )
    .unwrap();
    doc.set_entry(
        "Doc_1/DocumentRes.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:DrawParams>
    <ofd:DrawParam ID="50"><ofd:FillColor Value="20 60 220"/></ofd:DrawParam>
  </ofd:DrawParams>
</ofd:Res>"#
            .to_vec(),
    )
    .unwrap();
    doc.set_entry(
        "Doc_1/Pages/Page_0/Content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Content>
    <ofd:Layer ID="11" Type="Body">
      <ofd:PathObject ID="12" Boundary="10 10 40 40" Fill="true" Stroke="false" DrawParam="50">
        <ofd:AbbreviatedData>M 0 0 L 40 0 L 40 40 L 0 40 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
            .to_vec(),
    )
    .unwrap();

    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    assert_eq!(session.pages().len(), 3);
    for idx in 0..3 {
        assert_rgba_equal(&doc, &session, idx, 96.0);
        assert_eq!(
            session.page_svg(idx).unwrap(),
            doc.page_svg(idx).unwrap(),
            "page {idx} SVG mismatch"
        );
    }

    // Verify concurrent rendering across threads matches sequentially rendered output.
    let session = Arc::new(session);
    let handles: Vec<_> = (0..3)
        .map(|idx| {
            let doc = Arc::clone(&doc);
            let session = Arc::clone(&session);
            std::thread::spawn(move || assert_rgba_equal(&doc, &session, idx, 96.0))
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn render_session_preserves_signed_stamp_and_clip_parity() {
    // Minimal 2x2 red PNG encoded via `image`? Even simpler: use a real 1x1 red PNG literal.
    const RED_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 128 {
            out.push(content.len() as u8);
        } else {
            let bytes = content.len().to_be_bytes();
            let first = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
            out.push(0x80 | (bytes.len() - first) as u8);
            out.extend_from_slice(&bytes[first..]);
        }
        out.extend_from_slice(content);
        out
    }

    let picture = der_tlv(
        0x30,
        &[
            der_tlv(0x16, b"PNG"),
            der_tlv(0x04, RED_PNG),
            der_tlv(0x02, &[40]),
            der_tlv(0x02, &[40]),
        ]
        .concat(),
    );
    let seal_info = der_tlv(
        0x30,
        &[
            der_tlv(0x30, &[]),
            der_tlv(0x16, b"seal-1"),
            der_tlv(0x30, &[]),
            picture,
        ]
        .concat(),
    );
    let seal_der = der_tlv(0x30, &[seal_info, der_tlv(0x30, &[])].concat());

    let mut doc = OfdDocument::new();
    doc.add_blank_page(100.0, 100.0).unwrap();
    doc.add_blank_page(100.0, 100.0).unwrap();
    let page2_id = doc.pages().unwrap()[1].id.clone();

    let ofd_xml = std::str::from_utf8(doc.entry("OFD.xml").unwrap().unwrap())
        .unwrap()
        .replace(
            "</ofd:DocBody>",
            "<ofd:Signatures>Doc_0/Signs/Signatures.xml</ofd:Signatures></ofd:DocBody>",
        );
    doc.set_entry("OFD.xml", ofd_xml.into_bytes()).unwrap();
    doc.set_entry(
        "Doc_0/Signs/Signatures.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signatures xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:MaxSignId>1</ofd:MaxSignId>
  <ofd:Signature ID="1" Type="Seal" BaseLoc="Sign_0/Signature.xml"/>
</ofd:Signatures>"#
            .to_vec(),
    )
    .unwrap();
    let sig_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Signature xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:SignedInfo>
    <ofd:Provider ProviderName="test" Version="1.0" Company="test"/>
    <ofd:SignatureMethod>1.2.156.10197.1.501</ofd:SignatureMethod>
    <ofd:SignatureDateTime>20260101000000Z</ofd:SignatureDateTime>
    <ofd:References CheckMethod="1.2.156.10197.1.401"/>
    <ofd:StampAnnot ID="s1" PageRef="{page2_id}" Boundary="20 20 40 40" Clip="20 0 20 40"/>
    <ofd:StampAnnot ID="s2" PageRef="{page2_id}" Boundary="10 60 20 20"/>
    <ofd:Seal><ofd:BaseLoc>Seal.esl</ofd:BaseLoc></ofd:Seal>
  </ofd:SignedInfo>
  <ofd:SignedValue>SignedValue.dat</ofd:SignedValue>
</ofd:Signature>"#
    );
    doc.set_entry("Doc_0/Signs/Sign_0/Signature.xml", sig_xml.into_bytes())
        .unwrap();
    doc.set_entry("Doc_0/Signs/Sign_0/Seal.esl", seal_der).unwrap();
    doc.set_entry("Doc_0/Signs/Sign_0/SignedValue.dat", vec![0x30, 0x00])
        .unwrap();

    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    for idx in 0..2 {
        assert_rgba_equal(&doc, &session, idx, 96.0);
        assert_eq!(session.page_svg(idx).unwrap(), doc.page_svg(idx).unwrap());
    }
}

#[test]
fn render_session_optional_external_file_parity() {
    let Ok(path) = std::env::var("OFDRW_PARITY_FILE") else {
        return;
    };
    let doc = Arc::new(OfdDocument::open(&path).expect("open external OFD"));
    let session = OfdRenderSession::new(Arc::clone(&doc)).expect("build session");
    let count = session.pages().len();
    for idx in 0..count {
        assert_rgba_equal(&doc, &session, idx, 72.0);
    }
    let stats = session.stats();
    assert_eq!(stats.pages_scans, 1);
    assert_eq!(stats.source_xml_parses, count);
    eprintln!(
        "Verified bit-exact pixel parity on all {count} pages of {path} (stats={stats:?})"
    );
}

#[test]
fn missing_profile_in_second_body_does_not_block_first_page() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(30.0, 30.0).unwrap();
    let second = doc.append_document_body().unwrap();
    doc.append_blank_page(second, 30.0, 30.0).unwrap();
    doc.set_entry("Doc_1/PublicRes.xml", br#"<Res xmlns="http://www.ofdspec.org/2016"><ColorSpaces><ColorSpace ID="10" Type="RGB" Profile="missing.icc"/></ColorSpaces></Res>"#.to_vec()).unwrap();
    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    assert_rgba_equal(&doc, &session, 0, 72.0);
    let expected = doc.page_rgba(1, 72.0).unwrap_err().to_string();
    assert!(expected.contains("missing.icc"));
    assert_eq!(session.page_rgba(1, 72.0).unwrap_err().to_string(), expected);
}

#[test]
fn cross_dpi_render_tree_cache_and_isolated_profiling() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(100.0, 120.0).unwrap();
    let page_path = doc.pages().unwrap()[0].path.clone();
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area><ofd:PhysicalBox>0 0 100 120</ofd:PhysicalBox></ofd:Area>
  <ofd:Content>
    <ofd:Layer ID="10" Type="Body">
      <ofd:PathObject ID="11" Boundary="10 10 50 30" Fill="true" Stroke="false">
        <ofd:FillColor Value="40 90 180"/>
        <ofd:AbbreviatedData>M 0 0 L 50 0 L 50 30 L 0 30 C</ofd:AbbreviatedData>
      </ofd:PathObject>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;
    doc.set_entry(&page_path, xml.as_bytes().to_vec()).unwrap();

    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    let (thumb, t1) = session.page_rgba_profiled(0, 36.0).unwrap();
    assert_eq!(t1.misses, 1);
    assert_eq!(t1.hits, 0);
    assert!(t1.svg_bytes > 0);

    // Rendering the same page at hover DPI must hit the DPI-independent tree cache.
    let (hover, t2) = session.page_rgba_profiled(0, 120.0).unwrap();
    assert_eq!(t2.hits, 1);
    assert_eq!(t2.misses, 0);
    assert_eq!(t2.parse_tree, std::time::Duration::ZERO);
    assert!(hover.width > thumb.width * 3);
    assert_rgba_equal(&doc, &session, 0, 120.0);
}

#[test]
fn simple_image_only_page_uses_fast_raster_path_with_matching_output() {
    let mut doc = OfdDocument::new();
    doc.add_blank_page(100.0, 100.0).unwrap();
    // Create a simple 16x16 solid-blue PNG in memory.
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut data = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            data.extend_from_slice(&[20, 100, 220, 255]);
        }
        writer.write_image_data(&data).unwrap();
    }
    doc.set_entry("Doc_0/Res/scan.png", png_bytes).unwrap();
    doc.set_entry(
        "Doc_0/DocumentRes.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:MultiMedias>
    <ofd:MultiMedia ID="5" Type="Image" Format="PNG">
      <ofd:MediaFile>scan.png</ofd:MediaFile>
    </ofd:MultiMedia>
  </ofd:MultiMedias>
</ofd:Res>"#
            .to_vec(),
    )
    .unwrap();
    let doc_xml = std::str::from_utf8(doc.entry("Doc_0/Document.xml").unwrap().unwrap())
        .unwrap()
        .replace(
            "</ofd:CommonData>",
            "<ofd:DocumentRes>DocumentRes.xml</ofd:DocumentRes></ofd:CommonData>",
        );
    doc.set_entry("Doc_0/Document.xml", doc_xml.into_bytes())
        .unwrap();
    let page_path = doc.pages().unwrap()[0].path.clone();
    let page_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area><ofd:PhysicalBox>0 0 100 100</ofd:PhysicalBox></ofd:Area>
  <ofd:Content>
    <ofd:Layer ID="10" Type="Body">
      <ofd:ImageObject ID="11" Boundary="10 10 80 80" CTM="80 0 0 80 0 0" ResourceID="5"/>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#;
    doc.set_entry(&page_path, page_xml.as_bytes().to_vec()).unwrap();

    let doc = Arc::new(doc);
    let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
    let (fast, timings) = session.page_rgba_profiled(0, 72.0).unwrap();
    assert_eq!(timings.fast_image_hits, 1);
    assert_eq!(timings.parse_tree, std::time::Duration::ZERO);
    let reference = doc.page_rgba(0, 72.0).unwrap();
    assert_eq!((fast.width, fast.height), (reference.width, reference.height));
    // Check center pixel is exact blue and corner pixel is exact white.
    let corner = &fast.pixels[0..4];
    assert_eq!(corner, &[255, 255, 255, 255]);
    let mid = ((fast.height as usize / 2) * fast.width as usize + (fast.width as usize / 2)) * 4;
    assert_eq!(&fast.pixels[mid..mid + 4], &[20, 100, 220, 255]);
}

#[test]
fn simple_image_fast_path_strictly_obeys_boundary_and_falls_back_on_slight_overflow() {
    let make_doc = |ctm: &str| -> Arc<OfdDocument> {
        let mut doc = OfdDocument::new();
        doc.add_blank_page(120.0, 120.0).unwrap();
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 16, 16);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let mut data = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..(16 * 16) {
                data.extend_from_slice(&[220, 30, 30, 255]);
            }
            writer.write_image_data(&data).unwrap();
        }
        doc.set_entry("Doc_0/Res/red.png", png_bytes).unwrap();
        doc.set_entry(
            "Doc_0/DocumentRes.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Res xmlns:ofd="http://www.ofdspec.org/2016" BaseLoc="Res">
  <ofd:MultiMedias>
    <ofd:MultiMedia ID="5" Type="Image" Format="PNG">
      <ofd:MediaFile>red.png</ofd:MediaFile>
    </ofd:MultiMedia>
  </ofd:MultiMedias>
</ofd:Res>"#
                .to_vec(),
        )
        .unwrap();
        let doc_xml = std::str::from_utf8(doc.entry("Doc_0/Document.xml").unwrap().unwrap())
            .unwrap()
            .replace(
                "</ofd:CommonData>",
                "<ofd:DocumentRes>DocumentRes.xml</ofd:DocumentRes></ofd:CommonData>",
            );
        doc.set_entry("Doc_0/Document.xml", doc_xml.into_bytes())
            .unwrap();
        let page_path = doc.pages().unwrap()[0].path.clone();
        let page_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:Page xmlns:ofd="http://www.ofdspec.org/2016">
  <ofd:Area><ofd:PhysicalBox>0 0 120 120</ofd:PhysicalBox></ofd:Area>
  <ofd:Content>
    <ofd:Layer ID="10" Type="Body">
      <ofd:ImageObject ID="11" Boundary="10 10 100 100" CTM="{ctm}" ResourceID="5"/>
    </ofd:Layer>
  </ofd:Content>
</ofd:Page>"#
        );
        doc.set_entry(&page_path, page_xml.into_bytes()).unwrap();
        Arc::new(doc)
    };

    let pixel = |img: &ofdrw::PageRgba, x: usize, y: usize| -> [u8; 4] {
        let i = (y * img.width as usize + x) * 4;
        [
            img.pixels[i],
            img.pixels[i + 1],
            img.pixels[i + 2],
            img.pixels[i + 3],
        ]
    };

    // At 254 DPI (10 px/mm), Boundary="10 10 100 100" maps to [100..1100, 100..1100].
    let dpi = 254.0;

    // 1. Slight overflow on each of the four edges (0.45 mm = 4.5 px, previously bypassed 0.5 mm).
    let overflow_cases = [
        ("right", "100 0 0 100 0.45 0", (1102, 600), (1095, 600)),
        ("left", "100 0 0 100 -0.45 0", (97, 600), (105, 600)),
        ("bottom", "100 0 0 100 0 0.45", (600, 1102), (600, 1095)),
        ("top", "100 0 0 100 0 -0.45", (600, 97), (600, 105)),
    ];
    for (edge, ctm, outside_px, inside_px) in overflow_cases {
        let doc = make_doc(ctm);
        let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
        let (actual, timings) = session.page_rgba_profiled(0, dpi).unwrap();
        let expected = doc.page_rgba(0, dpi).unwrap();
        assert_eq!(
            timings.fast_image_hits, 0,
            "{edge} overflow must fall back to SVG path"
        );
        assert_eq!(
            pixel(&actual, outside_px.0, outside_px.1),
            [255, 255, 255, 255],
            "{edge} overflow leaked outside Boundary"
        );
        assert_eq!(
            pixel(&actual, inside_px.0, inside_px.1),
            [220, 30, 30, 255],
            "{edge} inside Boundary should remain red"
        );
        assert_eq!(
            actual.pixels, expected.pixels,
            "{edge} overflow must match reference SVG render"
        );
    }

    // 2. Strictly inside Boundary (offset + smaller size): stays on fast path and stays clipped.
    {
        let doc = make_doc("80 0 0 80 10 10");
        let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
        let (actual, timings) = session.page_rgba_profiled(0, dpi).unwrap();
        assert_eq!(timings.fast_image_hits, 1);
        assert_eq!(pixel(&actual, 150, 600), [255, 255, 255, 255]);
        assert_eq!(pixel(&actual, 600, 600), [220, 30, 30, 255]);
        assert_eq!(pixel(&actual, 1050, 600), [255, 255, 255, 255]);
    }

    // 3. Normal exact-fit scanned page: stays on fast path with clean white border outside Boundary.
    {
        let doc = make_doc("100 0 0 100 0 0");
        let session = OfdRenderSession::new(Arc::clone(&doc)).unwrap();
        let (actual, timings) = session.page_rgba_profiled(0, dpi).unwrap();
        assert_eq!(timings.fast_image_hits, 1);
        assert_eq!(pixel(&actual, 99, 600), [255, 255, 255, 255]);
        assert_eq!(pixel(&actual, 100, 600), [220, 30, 30, 255]);
        assert_eq!(pixel(&actual, 1099, 600), [220, 30, 30, 255]);
        assert_eq!(pixel(&actual, 1100, 600), [255, 255, 255, 255]);
        assert_eq!(pixel(&actual, 600, 99), [255, 255, 255, 255]);
        assert_eq!(pixel(&actual, 600, 1100), [255, 255, 255, 255]);
    }
}
