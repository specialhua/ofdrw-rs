//! Read-only preview session that reuses document-level page tables, per-body
//! resource indexes, bucketed annotations/signatures, and same-source XML parses
//! across page renders without altering OFD scoping or mutation semantics.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Diagnostic parse counters recorded by an [`OfdRenderSession`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RenderSessionStats {
    /// Number of full-document page-table scans performed.
    pub pages_scans: usize,
    /// Number of page/template source XML parses performed during rendering.
    pub source_xml_parses: usize,
    /// Number of page-local `<PageRes>` XML parses performed during rendering.
    pub page_res_parses: usize,
}

/// Sum of elapsed stage times across successful page renders in a profiling interval.
/// Parallel workers contribute independently. Bypassed trees exceed the cache input limit.
#[derive(Debug, Default, Clone, Copy)]
pub struct RenderTimings {
    pub hits: usize,
    pub misses: usize,
    pub bypasses: usize,
    pub fast_image_hits: usize,
    pub svg_bytes: usize,
    pub svg_build: std::time::Duration,
    pub fontdb_clone: std::time::Duration,
    pub embedded_fonts: std::time::Duration,
    pub parse_tree: std::time::Duration,
    pub rasterize: std::time::Duration,
}

struct DocBodyRenderIndex {
    root_path: String,
    base_dir: String,
    /// `resource_id_key(id) -> BaseLoc`, or an ambiguity error string matching `page_sources`.
    templates: Result<BTreeMap<String, Option<String>>, String>,
    /// Document-body fonts in `PublicRes` -> `DocumentRes` order, deduped by `resource_id_key`.
    fonts: Vec<FontInfo>,
    /// Cached embedded font paths in exact `build_raster_embedded_font_tokens` order.
    embedded_font_paths: Vec<String>,
    /// Lazily initialized shared fontdb with this body's embedded fonts loaded once.
    render_fontdb: OnceLock<Result<CachedRenderFontDb, String>>,
    /// `DocumentRes` -> `PublicRes` first-wins maps.
    composite_units: HashMap<String, String>,
    draw_params: HashMap<String, String>,
    colors: ColorResources,
    media: CachedMediaMap,
}

/// Immutable, thread-safe read-only preview session over an [`OfdDocument`].
///
/// Building a session parses `OFD.xml`, each `DocBody`'s `Document.xml`,
/// document-level `PublicRes`/`DocumentRes`, the page table, annotations, and
/// signatures once. Subsequent calls to [`Self::page_rgba`] and
/// [`Self::page_svg`] only parse the requested page's own XML (and its
/// templates / `<PageRes>` when present), keeping strict per-`DocBody` and
/// per-source scoping.
pub struct OfdRenderSession {
    document: Arc<OfdDocument>,
    pages: Vec<PageInfo>,
    duplicate_page_ids: HashSet<(usize, String)>,
    doc_bodies: Vec<Option<DocBodyRenderIndex>>,
    profile: OnceLock<Mutex<RenderTimings>>,
    annotations_by_page: Result<HashMap<(usize, String), Vec<AnnotationInfo>>, String>,
    signatures: Vec<SignatureInfo>,
    signatures_by_page: HashMap<(usize, String), Vec<usize>>,
    pages_scans: AtomicUsize,
    source_xml_parses: AtomicUsize,
    page_res_parses: AtomicUsize,
}

/// Normalized key matching [`same_page_id`] semantics (exact string or `u64` parse).
fn page_id_key(id: &str) -> String {
    id.parse::<u64>()
        .map(|value| value.to_string())
        .unwrap_or_else(|_| id.to_owned())
}

struct MergedSourceResources {
    fonts: Vec<FontInfo>,
    composite_units: HashMap<String, String>,
    draw_params: HashMap<String, String>,
    colors: ColorResources,
    media: CachedMediaMap,
}

enum ResolvedSourceResources<'a> {
    Shared(&'a DocBodyRenderIndex),
    Merged(Box<MergedSourceResources>),
}

impl<'a> ResolvedSourceResources<'a> {
    fn fonts(&self) -> &[FontInfo] {
        match self {
            Self::Shared(body) => &body.fonts,
            Self::Merged(merged) => &merged.fonts,
        }
    }

    fn as_svg_resources(
        &self,
        document_index: usize,
        source_path: &'a str,
        embedded_font_families: Option<&'a HashMap<String, String>>,
        prefer_image_substitution: bool,
        pdf_semantics: bool,
        include_hidden_text: bool,
    ) -> SvgRenderResources<'_> {
        match self {
            Self::Shared(body) => SvgRenderResources {
                document_index,
                source_path,
                fonts: &body.fonts,
                composite_units: &body.composite_units,
                draw_params: &body.draw_params,
                colors: &body.colors,
                media: Some(&body.media),
                embedded_font_families,
                prefer_image_substitution,
                pdf_semantics,
                include_hidden_text,
            },
            Self::Merged(merged) => SvgRenderResources {
                document_index,
                source_path,
                fonts: &merged.fonts,
                composite_units: &merged.composite_units,
                draw_params: &merged.draw_params,
                colors: &merged.colors,
                media: Some(&merged.media),
                embedded_font_families,
                prefer_image_substitution,
                pdf_semantics,
                include_hidden_text,
            },
        }
    }
}

impl OfdRenderSession {
    /// Build a read-only preview session from a shared [`OfdDocument`].
    pub fn new(document: Arc<OfdDocument>) -> Result<Self, OfdError> {
        let pages = document.pages()?;
        let mut seen_page_ids = HashSet::with_capacity(pages.len());
        let mut duplicate_page_ids = HashSet::new();
        for page in &pages {
            let key = (page.document_index, page_id_key(&page.id));
            if !seen_page_ids.insert(key.clone()) {
                duplicate_page_ids.insert(key);
            }
        }

        let roots = document.doc_roots()?;
        let mut doc_bodies = Vec::with_capacity(roots.len());
        for (document_index, root_path) in roots.into_iter().enumerate() {
            // An unusable index must not block pages that can render through scoped lookup.
            doc_bodies.push(build_doc_body_index(&document, document_index, root_path).ok());
        }

        let annotations_by_page = match document.annotations() {
            Ok(annotations) => {
                let mut grouped: HashMap<(usize, String), Vec<AnnotationInfo>> = HashMap::new();
                for annotation in annotations {
                    let key = (annotation.document_index, page_id_key(&annotation.page_id));
                    grouped.entry(key).or_default().push(annotation);
                }
                Ok(grouped)
            }
            Err(error) => Err(error.to_string()),
        };

        let signatures = document.signatures().unwrap_or_default();
        let mut signatures_by_page: HashMap<(usize, String), Vec<usize>> = HashMap::new();
        for (sig_idx, signature) in signatures.iter().enumerate() {
            let mut seen_on_sig = HashSet::new();
            for stamp in &signature.stamps {
                let key = (signature.document_index, page_id_key(&stamp.page_ref));
                if seen_on_sig.insert(key.clone()) {
                    signatures_by_page.entry(key).or_default().push(sig_idx);
                }
            }
        }

        Ok(Self {
            document,
            pages,
            duplicate_page_ids,
            doc_bodies,
            profile: OnceLock::new(),
            annotations_by_page,
            signatures,
            signatures_by_page,
            pages_scans: AtomicUsize::new(1),
            source_xml_parses: AtomicUsize::new(0),
            page_res_parses: AtomicUsize::new(0),
        })
    }

    /// Borrow the underlying [`OfdDocument`].
    pub fn document(&self) -> &Arc<OfdDocument> {
        &self.document
    }

    /// Enable stage timing for this session. Normal preview does not read a profiling clock.
    pub fn enable_render_timing(&self) {
        self.profile.get_or_init(Mutex::default);
    }

    /// Drain totals for completed renders since the previous call.
    pub fn take_render_timings(&self) -> Option<RenderTimings> {
        self.profile.get().map(|p| std::mem::take(&mut *p.lock().unwrap()))
    }

    /// Cached document page table in package order.
    pub fn pages(&self) -> &[PageInfo] {
        &self.pages
    }

    /// Return diagnostic parse counts recorded by this session so far.
    pub fn stats(&self) -> RenderSessionStats {
        RenderSessionStats {
            pages_scans: self.pages_scans.load(Ordering::Relaxed),
            source_xml_parses: self.source_xml_parses.load(Ordering::Relaxed),
            page_res_parses: self.page_res_parses.load(Ordering::Relaxed),
        }
    }

    /// Render a page to straight RGBA pixels on a white background using the
    /// session's cached page table and per-body resource indexes.
    pub fn page_rgba(&self, index: usize, dpi: f64) -> Result<PageRgba, OfdError> {
        self.page_rgba_with_options(index, dpi, RenderOptions::default())
    }

    /// Render a page to straight RGBA pixels and return isolated per-call stage timings
    /// (independent of any concurrent renders on other threads).
    pub fn page_rgba_profiled(
        &self,
        index: usize,
        dpi: f64,
    ) -> Result<(PageRgba, RenderTimings), OfdError> {
        let mut local = RenderTimings::default();
        let page = self.page_rgba_inner(index, dpi, RenderOptions::default(), Some(&mut local))?;
        Ok((page, local))
    }

    /// Render a page to straight RGBA pixels with explicit render options.
    pub fn page_rgba_with_options(
        &self,
        index: usize,
        dpi: f64,
        options: RenderOptions,
    ) -> Result<PageRgba, OfdError> {
        self.page_rgba_inner(index, dpi, options, None)
    }

    fn page_rgba_inner(
        &self,
        index: usize,
        dpi: f64,
        options: RenderOptions,
        mut local_profile: Option<&mut RenderTimings>,
    ) -> Result<PageRgba, OfdError> {
        if !dpi.is_finite() || !(1.0..=1200.0).contains(&dpi) {
            return Err(OfdError::Invalid(
                "render DPI must be between 1 and 1200".into(),
            ));
        }
        let track = self.profile.get().is_some() || local_profile.is_some();
        if let Some((fast_page, raster_dur)) =
            self.try_render_simple_image_page(index, dpi, options)?
        {
            if track {
                let record = |t: &mut RenderTimings| {
                    t.fast_image_hits += 1;
                    t.rasterize += raster_dur;
                };
                if let Some(profile) = self.profile.get() {
                    record(&mut profile.lock().unwrap());
                }
                if let Some(local) = local_profile.as_deref_mut() {
                    record(local);
                }
            }
            return Ok(fast_page);
        }

        let t_svg = track.then(std::time::Instant::now);
        let (svg, embedded_font_paths) =
            self.render_page_svg_body(index, options, false, 0, false, false)?;
        let svg_dur = t_svg.map(|t| t.elapsed()).unwrap_or_default();
        if track {
            if let Some(profile) = self.profile.get() {
                profile.lock().unwrap().svg_build += svg_dur;
            }
            if let Some(local) = local_profile.as_deref_mut() {
                local.svg_build += svg_dur;
            }
        }

        let page = &self.pages[index];
        let body = self
            .doc_bodies
            .get(page.document_index)
            .and_then(Option::as_ref);
        let cached_fontdb = if let Some(body) =
            body.filter(|body| body.embedded_font_paths == embedded_font_paths)
        {
            let mut init_clone = std::time::Duration::ZERO;
            let mut init_load = std::time::Duration::ZERO;
            let res = body.render_fontdb.get_or_init(|| {
                let mut font_slices = Vec::with_capacity(body.embedded_font_paths.len());
                for path in &body.embedded_font_paths {
                    match self.document.required_entry(path) {
                        Ok(bytes) => font_slices.push(bytes),
                        Err(err) => return Err(err.to_string()),
                    }
                }
                let (built, c_time, l_time) = build_cached_render_fontdb(&font_slices);
                init_clone = c_time;
                init_load = l_time;
                Ok(built)
            });
            if track && (init_clone > std::time::Duration::ZERO || init_load > std::time::Duration::ZERO) {
                if let Some(profile) = self.profile.get() {
                    let mut p = profile.lock().unwrap();
                    p.fontdb_clone += init_clone;
                    p.embedded_fonts += init_load;
                }
                if let Some(local) = local_profile.as_deref_mut() {
                    local.fontdb_clone += init_clone;
                    local.embedded_fonts += init_load;
                }
            }
            res.as_ref().ok()
        } else {
            None
        };

        let mut embedded_fonts = Vec::new();
        if cached_fontdb.is_none() {
            embedded_fonts.reserve(embedded_font_paths.len());
            for path in &embedded_font_paths {
                embedded_fonts.push(self.document.required_entry(path)?);
            }
        }
        let pixmap = self.document.render_page_svg_with_fonts(
            dpi,
            &svg,
            &embedded_fonts,
            cached_fontdb,
            true,
            self.profile.get(),
            local_profile,
        )?;
        let image = straight_rgba(&pixmap);
        Ok(PageRgba {
            width: image.width(),
            height: image.height(),
            pixels: image.into_raw(),
        })
    }

    /// Fast direct rasterization for pure scanned/image-only OFD pages: bypasses
    /// PNG re-encoding, Base64, SVG serialization/parsing, and `usvg` tree construction.
    fn try_render_simple_image_page(
        &self,
        index: usize,
        dpi: f64,
        options: RenderOptions,
    ) -> Result<Option<(PageRgba, std::time::Duration)>, OfdError> {
        let Some(page) = self.pages.get(index) else {
            return Ok(None);
        };
        let page_key = (page.document_index, page_id_key(&page.id));
        if self.duplicate_page_ids.contains(&page_key) || page.application_box.is_some() {
            return Ok(None);
        }
        let Some([px, py, pw, ph]) = page.physical_box else {
            return Ok(None);
        };
        if pw <= 0.0 || ph <= 0.0 {
            return Ok(None);
        }
        let Some(Some(body)) = self.doc_bodies.get(page.document_index) else {
            return Ok(None);
        };
        if self
            .annotations_by_page
            .as_ref()
            .ok()
            .is_some_and(|map| map.contains_key(&page_key))
            || self.signatures_by_page.contains_key(&page_key)
        {
            return Ok(None);
        }
        let Ok(page_bytes) = self.document.required_entry(&page.path) else {
            return Ok(None);
        };
        let Ok(page_xml) = parse_xml(&page.path, page_bytes) else {
            return Ok(None);
        };
        let root = page_xml.root_element();
        if root
            .children()
            .any(|node| is_ofd_element(node, "Template") || is_ofd_element(node, "PageRes"))
        {
            return Ok(None);
        }
        let Some(content) = root
            .children()
            .find(|node| is_ofd_element(*node, "Content"))
        else {
            return Ok(None);
        };

        struct SimpleImageDraw {
            media_path: String,
            format: Option<String>,
            dst_x: i64,
            dst_y: i64,
            dst_w: u32,
            dst_h: u32,
            clip_x0: i64,
            clip_y0: i64,
            clip_x1: i64,
            clip_y1: i64,
            nearest: bool,
        }

        let target_w = ((pw * dpi / 25.4).round().max(1.0)) as u32;
        let target_h = ((ph * dpi / 25.4).round().max(1.0)) as u32;
        let pixels = u64::from(target_w) * u64::from(target_h);
        if pixels == 0 || pixels > 64_000_000 {
            return Ok(None);
        }
        let scale_x = f64::from(target_w) / pw;
        let scale_y = f64::from(target_h) / ph;

        let mut layers = Vec::new();
        for (layer_idx, layer) in content
            .children()
            .filter(|node| is_ofd_element(*node, "Layer"))
            .enumerate()
        {
            let Ok((_, type_order)) = layer_type_order(layer.attribute("Type")) else {
                return Ok(None);
            };
            layers.push((type_order, layer_idx, layer));
        }
        layers.sort_by_key(|(type_order, layer_idx, _)| (*type_order, *layer_idx));

        let mut draws = Vec::new();
        for (_, _, layer) in layers {
            for obj in page_block_graphic_objects(layer) {
                if !is_element(obj, "ImageObject") {
                    return Ok(None);
                }
                let Ok(alpha) = visible_graphic_alpha(obj) else {
                    return Ok(None);
                };
                let Some(alpha) = alpha else {
                    continue;
                };
                if alpha != 255
                    || obj.attribute("ImageMask").is_some()
                    || obj.attribute("DrawParam").is_some()
                    || obj
                        .attribute("BlendMode")
                        .is_some_and(|m| !m.eq_ignore_ascii_case("normal"))
                    || obj.children().any(|child| {
                        is_ofd_element(child, "Clips") || is_ofd_element(child, "Border")
                    })
                {
                    return Ok(None);
                }
                let Some(res_id) = obj.attribute("ResourceID") else {
                    continue;
                };
                let selected_id = if options.prefer_image_substitution {
                    obj.attribute("Substitution").unwrap_or(res_id)
                } else {
                    res_id
                };
                let Some(Ok((media_path, format))) =
                    body.media.get(&resource_id_key(selected_id))
                else {
                    return Ok(None);
                };
                let Some([bx, by, bw, bh]) = obj.attribute("Boundary").and_then(parse_box) else {
                    return Ok(None);
                };
                if bw <= 0.0 || bh <= 0.0 {
                    return Ok(None);
                }
                let (tx, ty, iw, ih) = match obj.attribute("CTM") {
                    None => (0.0, 0.0, 1.0, 1.0),
                    Some(raw) => {
                        let vals: Vec<f64> = raw
                            .split_whitespace()
                            .filter_map(|s| s.parse::<f64>().ok())
                            .collect();
                        if vals.len() != 6
                            || !vals.iter().all(|v| v.is_finite())
                            || vals[1].abs() > 1e-6
                            || vals[2].abs() > 1e-6
                            || vals[0] <= 0.0
                            || vals[3] <= 0.0
                        {
                            return Ok(None);
                        }
                        (vals[4], vals[5], vals[0], vals[3])
                    }
                };
                // Strictly enforce object Boundary: any overflow beyond floating-point noise
                // must fall back to the SVG path for exact sub-pixel clipPath handling.
                const BOUNDARY_EPS_MM: f64 = 1e-6;
                if tx < -BOUNDARY_EPS_MM
                    || ty < -BOUNDARY_EPS_MM
                    || tx + iw > bw + BOUNDARY_EPS_MM
                    || ty + ih > bh + BOUNDARY_EPS_MM
                {
                    return Ok(None);
                }
                let ix = bx + tx;
                let iy = by + ty;
                let nearest = match obj.attribute("Interpolate") {
                    Some(v) if v.eq_ignore_ascii_case("false") => true,
                    Some(v) if v.eq_ignore_ascii_case("true") => false,
                    None => false,
                    Some(_) => return Ok(None),
                };
                let dst_x = ((ix - px) * scale_x).round() as i64;
                let dst_y = ((iy - py) * scale_y).round() as i64;
                let dst_x1 = ((ix + iw - px) * scale_x).round() as i64;
                let dst_y1 = ((iy + ih - py) * scale_y).round() as i64;
                let dst_w = (dst_x1 - dst_x).max(1) as u32;
                let dst_h = (dst_y1 - dst_y).max(1) as u32;
                let clip_x0 = ((bx - px) * scale_x).round() as i64;
                let clip_y0 = ((by - py) * scale_y).round() as i64;
                let clip_x1 = ((bx + bw - px) * scale_x).round() as i64;
                let clip_y1 = ((by + bh - py) * scale_y).round() as i64;
                draws.push(SimpleImageDraw {
                    media_path: media_path.clone(),
                    format: format.clone(),
                    dst_x,
                    dst_y,
                    dst_w,
                    dst_h,
                    clip_x0,
                    clip_y0,
                    clip_x1,
                    clip_y1,
                    nearest,
                });
            }
        }
        if draws.is_empty() {
            return Ok(None);
        }

        let t0 = std::time::Instant::now();
        self.source_xml_parses.fetch_add(1, Ordering::Relaxed);
        let mut canvas = vec![255u8; (target_w as usize) * (target_h as usize) * 4];
        for draw in draws {
            let Some(bytes) = self.document.entry(&draw.media_path)? else {
                continue;
            };
            let decoded = match decode_image_direct(bytes, draw.format.as_deref()) {
                Ok(img) => img,
                Err(_) => return Ok(None),
            };
            let filter = if draw.nearest {
                image::imageops::FilterType::Nearest
            } else {
                image::imageops::FilterType::Triangle
            };
            let resized = if decoded.width() == draw.dst_w && decoded.height() == draw.dst_h {
                decoded
            } else {
                image::imageops::resize(&decoded, draw.dst_w, draw.dst_h, filter)
            };
            let src_raw = resized.as_raw();
            let sw = resized.width() as usize;
            let sh = resized.height() as usize;
            let tw = target_w as usize;
            let th = target_h as usize;
            let y0 = draw.dst_y.max(draw.clip_y0).max(0) as usize;
            let x0 = draw.dst_x.max(draw.clip_x0).max(0) as usize;
            let y_end = (draw.dst_y + sh as i64)
                .min(draw.clip_y1)
                .min(th as i64)
                .max(0) as usize;
            let x_end = (draw.dst_x + sw as i64)
                .min(draw.clip_x1)
                .min(tw as i64)
                .max(0) as usize;
            for y in y0..y_end {
                let sy = (y as i64 - draw.dst_y) as usize;
                for x in x0..x_end {
                    let sx = (x as i64 - draw.dst_x) as usize;
                    let si = (sy * sw + sx) * 4;
                    let di = (y * tw + x) * 4;
                    let a = src_raw[si + 3];
                    if a == 255 {
                        canvas[di..di + 4].copy_from_slice(&src_raw[si..si + 4]);
                    } else if a > 0 {
                        let af = u32::from(a);
                        let inv = 255 - af;
                        canvas[di] = ((u32::from(src_raw[si]) * af + u32::from(canvas[di]) * inv + 127) / 255) as u8;
                        canvas[di + 1] = ((u32::from(src_raw[si + 1]) * af + u32::from(canvas[di + 1]) * inv + 127) / 255) as u8;
                        canvas[di + 2] = ((u32::from(src_raw[si + 2]) * af + u32::from(canvas[di + 2]) * inv + 127) / 255) as u8;
                        canvas[di + 3] = 255;
                    }
                }
            }
        }
        Ok(Some((
            PageRgba {
                width: target_w,
                height: target_h,
                pixels: canvas,
            },
            t0.elapsed(),
        )))
    }

    /// Export one page as standalone SVG using the session's cached indexes.
    pub fn page_svg(&self, index: usize) -> Result<String, OfdError> {
        let (svg, _) =
            self.render_page_svg_body(index, RenderOptions::default(), false, 0, true, false)?;
        Ok(svg)
    }

    fn render_page_svg_body(
        &self,
        index: usize,
        options: RenderOptions,
        for_print: bool,
        nested_seal_depth: usize,
        embed_fonts: bool,
        pdf_semantics: bool,
    ) -> Result<(String, Vec<String>), OfdError> {
        let page = self.pages.get(index).ok_or(OfdError::PageIndex {
            index,
            count: self.pages.len(),
        })?;
        let page_key = (page.document_index, page_id_key(&page.id));
        if self.duplicate_page_ids.contains(&page_key) {
            return Err(OfdError::Invalid(format!(
                "duplicate page ID {} in document {}",
                page.id, page.document_index
            )));
        }
        let [x, y, width, height] = page
            .physical_box
            .ok_or_else(|| OfdError::Invalid(format!("page {} has no physical box", page.id)))?;
        if width <= 0.0 || height <= 0.0 {
            return Err(OfdError::Invalid(format!(
                "page {} has invalid physical dimensions",
                page.id
            )));
        }
        let body = self
            .doc_bodies
            .get(page.document_index)
            .ok_or_else(|| OfdError::Invalid("document index is out of bounds".into()))?;

        let Some(body) = body else {
            // An unused or shadowed resource can prevent building the shared index.
            // Let the original per-page lookup decide whether this page is renderable.
            let (paths, tokens) = if embed_fonts {
                (Vec::new(), HashMap::new())
            } else {
                build_raster_embedded_font_tokens(&self.document.fonts_for_page_sources(index)?)
            };
            let svg = self.document.page_svg_for_output_with_tokens(
                index,
                options,
                for_print,
                nested_seal_depth,
                embed_fonts,
                pdf_semantics,
                (!tokens.is_empty()).then_some(&tokens),
                embed_fonts || pdf_semantics,
            )?;
            return Ok((svg, paths));
        };

        // Parse the page XML once and reuse it for templates, layers, and <PageRes>.
        let page_bytes = self.document.required_entry(&page.path)?;
        self.source_xml_parses.fetch_add(1, Ordering::Relaxed);
        let page_xml = parse_xml(&page.path, page_bytes)?;

        // Collect page sources (templates in declaration order, then the page itself).
        let mut sources = Vec::new();
        for template in page_xml
            .root_element()
            .children()
            .filter(|node| is_ofd_element(*node, "Template"))
        {
            let id = template.attribute("TemplateID").ok_or_else(|| {
                OfdError::Invalid(format!("template on {} has no TemplateID", page.path))
            })?;
            let definitions = body
                .templates
                .as_ref()
                .map_err(|msg| OfdError::Invalid(msg.clone()))?;
            let loc = definitions
                .get(&resource_id_key(id))
                .ok_or_else(|| {
                    OfdError::Invalid(format!(
                        "template {id} is not defined in {}",
                        body.root_path
                    ))
                })?
                .as_deref()
                .ok_or_else(|| {
                    OfdError::Invalid(format!(
                        "template {id} has no BaseLoc in {}",
                        body.root_path
                    ))
                })?;
            let path = self
                .document
                .required_referenced_entry_path(resolve_path(&body.base_dir, loc)?)?;
            self.document.required_entry(&path)?;
            sources.push(PageSourceInfo {
                path,
                template_id: Some(id.to_owned()),
                z_order: template.attribute("ZOrder").map(str::to_owned),
            });
        }
        sources.push(PageSourceInfo {
            path: page.path.clone(),
            template_id: None,
            z_order: None,
        });

        // Parse each distinct template XML once and resolve each unique source's resources once.
        let mut parsed_templates: HashMap<&str, roxmltree::Document<'_>> = HashMap::new();
        for source in &sources {
            if source.path != page.path && !parsed_templates.contains_key(source.path.as_str()) {
                let bytes = self.document.required_entry(&source.path)?;
                self.source_xml_parses.fetch_add(1, Ordering::Relaxed);
                let parsed = parse_xml(&source.path, bytes)?;
                parsed_templates.insert(source.path.as_str(), parsed);
            }
        }

        let mut source_resources: HashMap<&str, ResolvedSourceResources<'_>> = HashMap::new();
        for source in &sources {
            if source_resources.contains_key(source.path.as_str()) {
                continue;
            }
            let doc_xml = if source.path == page.path {
                &page_xml
            } else {
                &parsed_templates[source.path.as_str()]
            };
            let resolved =
                self.resolve_source_resources(&source.path, doc_xml, page.document_index, body)?;
            source_resources.insert(source.path.as_str(), resolved);
        }

        // Collect all fonts across sources in exact `fonts_for_page_sources` order.
        let mut all_source_fonts = Vec::new();
        let mut seen_font_keys = HashSet::new();
        for source in &sources {
            for font in source_resources[source.path.as_str()].fonts() {
                if seen_font_keys.insert((resource_id_key(&font.id), font.resource_path.clone())) {
                    all_source_fonts.push(font.clone());
                }
            }
        }

        let (embedded_font_paths, raster_tokens) = if embed_fonts {
            (Vec::new(), HashMap::new())
        } else {
            build_raster_embedded_font_tokens(&all_source_fonts)
        };
        let include_hidden_text = embed_fonts || pdf_semantics;

        let mut svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}mm\" height=\"{height}mm\" viewBox=\"{x} {y} {width} {height}\">"
        );
        let font_families = if embed_fonts {
            let (faces, families) = self.svg_embedded_font_faces_cached(
                page,
                &sources,
                &page_xml,
                &parsed_templates,
                &source_resources,
                all_source_fonts,
            )?;
            if !faces.is_empty() {
                svg.push_str(&format!(
                    "<defs><style>{}</style></defs>",
                    escape_xml(&faces)
                ));
            }
            Some(families)
        } else if !raster_tokens.is_empty() {
            Some(raster_tokens)
        } else {
            None
        };

        if let Some([ax, ay, aw, ah]) = page.application_box {
            if aw <= 0.0 || ah <= 0.0 {
                return Err(OfdError::Invalid(format!(
                    "page {} has invalid application dimensions",
                    page.id
                )));
            }
            svg.push_str(&format!(
                "<defs><clipPath id=\"ofd-application-clip\" clipPathUnits=\"userSpaceOnUse\"><rect x=\"{ax}\" y=\"{ay}\" width=\"{aw}\" height=\"{ah}\"/></clipPath></defs><g clip-path=\"url(#ofd-application-clip)\">"
            ));
        }

        let mut clip_serial = 0;

        // Collect and sort layers using the already-parsed source XMLs (no re-parse).
        let mut sorted_layers = Vec::new();
        for (source_index, source) in sources.iter().enumerate() {
            let parsed = if source.path == page.path {
                &page_xml
            } else {
                &parsed_templates[source.path.as_str()]
            };
            let Some(content) = parsed
                .root_element()
                .children()
                .find(|node| is_ofd_element(*node, "Content"))
            else {
                continue;
            };
            for (source_layer_index, layer) in content
                .children()
                .filter(|node| is_ofd_element(*node, "Layer"))
                .enumerate()
            {
                let (_, type_order) = layer_type_order(layer.attribute("Type"))?;
                let phase = if source.template_id.is_some() {
                    match source.z_order.as_deref().unwrap_or("Body") {
                        "Background" => 0,
                        "Body" => 2,
                        "Foreground" => 4,
                        value => {
                            return Err(OfdError::Invalid(format!(
                                "invalid template ZOrder: {value}"
                            )))
                        }
                    }
                } else {
                    match type_order {
                        0 => 1,
                        1 => 3,
                        _ => 5,
                    }
                };
                sorted_layers.push((
                    phase,
                    type_order,
                    source_index,
                    source_layer_index,
                    source.path.as_str(),
                    layer.attribute("ID"),
                    layer,
                ));
            }
        }
        sorted_layers.sort_by_key(|(phase, type_order, source_index, layer_index, ..)| {
            (*phase, *type_order, *source_index, *layer_index)
        });

        for (_, _, _, _, source_path, layer_id, layer) in sorted_layers {
            let render_resources = source_resources[source_path].as_svg_resources(
                page.document_index,
                source_path,
                font_families.as_ref(),
                options.prefer_image_substitution,
                pdf_semantics,
                include_hidden_text,
            );
            svg.push_str(&format!(
                "<g data-ofd-source=\"{}\" data-ofd-layer=\"{}\">",
                escape_xml(source_path),
                escape_xml(layer_id.unwrap_or(""))
            ));
            for object in page_block_graphic_objects(layer) {
                self.document.render_svg_object(
                    object,
                    &render_resources,
                    &mut clip_serial,
                    &mut svg,
                    0,
                    &[],
                )?;
            }
            svg.push_str("</g>");
        }

        // Render page annotations from pre-bucketed map; reuse parsed PageAnnot XML per file.
        let annotations_map = self
            .annotations_by_page
            .as_ref()
            .map_err(|msg| OfdError::Invalid(msg.clone()))?;
        if let Some(page_annotations) = annotations_map.get(&page_key) {
            let page_resources = source_resources[page.path.as_str()].as_svg_resources(
                page.document_index,
                &page.path,
                font_families.as_ref(),
                options.prefer_image_substitution,
                pdf_semantics,
                include_hidden_text,
            );
            let separate_appearances = for_print
                && page_annotations
                    .iter()
                    .any(|a| a.parameters.contains_key("PDFSourceSubtype"));
            let mut parsed_annot_files: HashMap<&str, roxmltree::Document<'_>> = HashMap::new();
            for annotation in page_annotations {
                if for_print
                    && (separate_appearances
                        || annotation.parameters.contains_key("PDFMarkupQuads")
                        || annotation.parameters.contains_key("PDFTextIcon")
                        || annotation.parameters.contains_key("PDFShape"))
                {
                    continue;
                }
                if !annotation_bool_attribute(annotation, "Visible")?
                    || (for_print && !annotation_bool_attribute(annotation, "Print")?)
                {
                    continue;
                }
                if !parsed_annot_files.contains_key(annotation.source_path.as_str()) {
                    let bytes = self.document.required_entry(&annotation.source_path)?;
                    let parsed = parse_xml(&annotation.source_path, bytes)?;
                    parsed_annot_files.insert(annotation.source_path.as_str(), parsed);
                }
                let parsed = &parsed_annot_files[annotation.source_path.as_str()];
                let node = parsed
                    .root_element()
                    .children()
                    .find(|node| {
                        is_ofd_element(*node, "Annot")
                            && node.attribute("ID") == Some(annotation.id.as_str())
                    })
                    .ok_or_else(|| {
                        OfdError::Invalid(format!("annotation {} is missing", annotation.id))
                    })?;
                let appearance = descendant(node, "Appearance").ok_or_else(|| {
                    OfdError::Invalid(format!("annotation {} has no Appearance", annotation.id))
                })?;
                let [ax, ay, _, _] = appearance
                    .attribute("Boundary")
                    .and_then(parse_box)
                    .ok_or_else(|| {
                        OfdError::Invalid(format!(
                            "annotation {} has invalid Boundary",
                            annotation.id
                        ))
                    })?;
                svg.push_str(&format!(
                    "<g data-ofd-annotation=\"{}\" transform=\"translate({ax} {ay})\">",
                    escape_xml(&annotation.id)
                ));
                for object in appearance.descendants().filter(|node| {
                    is_ofd_element(*node, "CompositeObject")
                        || is_ofd_element(*node, "TextObject")
                        || is_ofd_element(*node, "PathObject")
                        || is_ofd_element(*node, "ImageObject")
                }) {
                    if object.ancestors().any(|ancestor| {
                        is_ofd_element(ancestor, "Clip") || is_ofd_element(ancestor, "Pattern")
                    }) {
                        continue;
                    }
                    self.document.render_svg_object(
                        object,
                        &page_resources,
                        &mut clip_serial,
                        &mut svg,
                        0,
                        &[],
                    )?;
                }
                svg.push_str("</g>");
            }
        }

        // Render signatures targeting this page from pre-bucketed map.
        if let Some(sig_indices) = self.signatures_by_page.get(&page_key) {
            for &sig_idx in sig_indices {
                let signature = &self.signatures[sig_idx];
                let seal_der = if let Some(path) = &signature.seal_path {
                    self.document.required_raw_entry(path).ok()
                } else {
                    self.document
                        .required_raw_entry(&signature.signed_value_path)
                        .ok()
                        .and_then(|value| parse_ses_signed_value(value).ok())
                        .map(|value| value.seal_der)
                };
                let Some(seal_der) = seal_der else { continue };
                let Ok(seal) = parse_ses_seal(seal_der) else {
                    continue;
                };
                let Ok((picture_type, picture_bytes)) = ses_seal_picture(seal.info_der) else {
                    continue;
                };
                let (mime, image_data) = if picture_type.eq_ignore_ascii_case("ofd") {
                    if nested_seal_depth >= 3 {
                        return Err(OfdError::Limit(
                            "nested OFD seals exceed depth limit".into(),
                        ));
                    }
                    let Ok(seal_document) = OfdDocument::from_bytes(picture_bytes) else {
                        continue;
                    };
                    let Ok(png) = seal_document.page_png_with_options_and_depth(
                        0,
                        96.0,
                        options,
                        nested_seal_depth + 1,
                        false,
                    ) else {
                        continue;
                    };
                    ("image/png", Cow::Owned(png))
                } else if picture_type.eq_ignore_ascii_case("svg") {
                    let Ok(png) = svg_seal_to_png(picture_bytes) else {
                        continue;
                    };
                    ("image/png", Cow::Owned(png))
                } else {
                    let Ok(image) = svg_image_data(picture_bytes, Some(picture_type)) else {
                        continue;
                    };
                    image
                };
                let image_base64 = STANDARD.encode(image_data.as_ref());
                for stamp in signature
                    .stamps
                    .iter()
                    .filter(|stamp| same_page_id(&stamp.page_ref, &page.id))
                {
                    let Some([stamp_x, stamp_y, stamp_width, stamp_height]) = stamp.boundary else {
                        continue;
                    };
                    if ![stamp_x, stamp_y, stamp_width, stamp_height]
                        .iter()
                        .all(|value| value.is_finite())
                        || stamp_width <= 0.0
                        || stamp_height <= 0.0
                    {
                        continue;
                    }
                    let mut clip_attribute = String::new();
                    if let Some([clip_x, clip_y, clip_width, clip_height]) = stamp.clip {
                        let clip_page_x = stamp_x + clip_x;
                        let clip_page_y = stamp_y + clip_y;
                        if ![clip_page_x, clip_page_y, clip_width, clip_height]
                            .iter()
                            .all(|value| value.is_finite())
                            || clip_width <= 0.0
                            || clip_height <= 0.0
                        {
                            continue;
                        }
                        clip_serial += 1;
                        let clip_id = format!("ofd-stamp-clip-{clip_serial}");
                        svg.push_str(&format!(
                            "<defs><clipPath id=\"{clip_id}\" clipPathUnits=\"userSpaceOnUse\"><rect x=\"{clip_page_x}\" y=\"{clip_page_y}\" width=\"{clip_width}\" height=\"{clip_height}\"/></clipPath></defs>"
                        ));
                        clip_attribute = format!(" clip-path=\"url(#{clip_id})\"");
                    }
                    svg.push_str(&format!(
                        "<image data-ofd-stamp=\"{}\" x=\"{stamp_x}\" y=\"{stamp_y}\" width=\"{stamp_width}\" height=\"{stamp_height}\" preserveAspectRatio=\"none\"{clip_attribute} href=\"data:{mime};base64,{image_base64}\"/>",
                        escape_xml(&stamp.id),
                    ));
                }
            }
        }

        if page.application_box.is_some() {
            svg.push_str("</g>");
        }
        svg.push_str("</svg>");
        Ok((svg, embedded_font_paths))
    }

    fn resolve_source_resources<'a>(
        &'a self,
        source_path: &str,
        source_xml: &roxmltree::Document<'_>,
        document_index: usize,
        body: &'a DocBodyRenderIndex,
    ) -> Result<ResolvedSourceResources<'a>, OfdError> {
        let mut page_res_paths = Vec::new();
        for node in source_xml
            .root_element()
            .children()
            .filter(|node| is_ofd_element(*node, "PageRes"))
        {
            let loc = element_text(node);
            if loc.is_empty() {
                return Err(OfdError::Invalid(format!(
                    "PageRes in {source_path} has no path"
                )));
            }
            let path = resolve_path(&parent_path(source_path), loc.as_ref())?;
            let actual = self
                .document
                .matching_entry_path(&path)?
                .ok_or_else(|| OfdError::Invalid(format!("missing entry {path}")))?;
            page_res_paths.push(actual);
        }
        if page_res_paths.is_empty() {
            return Ok(ResolvedSourceResources::Shared(body));
        }

        self.page_res_parses
            .fetch_add(page_res_paths.len(), Ordering::Relaxed);

        // Merge with exact PageRes-first priority matching `OfdDocument`.
        let mut fonts = Vec::new();
        let mut seen_fonts = HashSet::new();
        let mut composite_units = HashMap::new();
        let mut draw_params = HashMap::new();
        let mut spaces = HashMap::new();
        let mut media = HashMap::new();

        for path in &page_res_paths {
            for font in self.document.fonts_in_resource_file(path, document_index)? {
                if seen_fonts.insert(resource_id_key(&font.id)) {
                    fonts.push(font);
                }
            }
            for (id, xml) in self
                .document
                .resource_elements_in_file(path, "CompositeGraphicUnit")?
            {
                composite_units.entry(resource_id_key(&id)).or_insert(xml);
            }
            for (id, xml) in self.document.resource_elements_in_file(path, "DrawParam")? {
                draw_params.entry(resource_id_key(&id)).or_insert(xml);
            }
            self.document.load_color_spaces_in_file(path, &mut spaces)?;
            load_media_in_resource_file(&self.document, path, &mut media)?;
        }

        for font in &body.fonts {
            if seen_fonts.insert(resource_id_key(&font.id)) {
                fonts.push(font.clone());
            }
        }
        for (id, xml) in &body.composite_units {
            composite_units
                .entry(id.clone())
                .or_insert_with(|| xml.clone());
        }
        for (id, xml) in &body.draw_params {
            draw_params.entry(id.clone()).or_insert_with(|| xml.clone());
        }
        for (id, space) in &body.colors.spaces {
            spaces.entry(id.clone()).or_insert_with(|| space.clone());
        }
        for (id, entry) in &body.media {
            media.entry(id.clone()).or_insert_with(|| entry.clone());
        }

        Ok(ResolvedSourceResources::Merged(Box::new(
            MergedSourceResources {
                fonts,
                composite_units,
                draw_params,
                colors: ColorResources {
                    spaces,
                    default_id: body.colors.default_id.clone(),
                },
                media,
            },
        )))
    }

    fn svg_embedded_font_faces_cached(
        &self,
        page: &PageInfo,
        sources: &[PageSourceInfo],
        page_xml: &roxmltree::Document<'_>,
        parsed_templates: &HashMap<&str, roxmltree::Document<'_>>,
        source_resources: &HashMap<&str, ResolvedSourceResources<'_>>,
        mut fonts: Vec<FontInfo>,
    ) -> Result<(String, HashMap<String, String>), OfdError> {
        let mut total_embedded_bytes = 0usize;
        let mut measured_paths = HashSet::new();
        for font in &fonts {
            let Some(path) = font.embedded_path.as_ref() else {
                continue;
            };
            if !measured_paths.insert(path) {
                continue;
            }
            let bytes = self.document.required_entry(path)?;
            if matches!(
                bytes.get(..4),
                Some(b"OTTO" | b"\0\x01\0\0" | b"true" | b"ttcf")
            ) {
                total_embedded_bytes = total_embedded_bytes.saturating_add(bytes.len());
            }
        }
        if total_embedded_bytes > MAX_SVG_EMBEDDED_FONT_BYTES {
            let mut used_paths = HashSet::new();
            for source in sources {
                let parsed = if source.path == page.path {
                    page_xml
                } else {
                    &parsed_templates[source.path.as_str()]
                };
                let res = &source_resources[source.path.as_str()];
                let src_fonts = res.fonts();
                collect_svg_font_paths(parsed.root_element(), src_fonts, &mut used_paths);
                let composites = match res {
                    ResolvedSourceResources::Shared(body) => &body.composite_units,
                    ResolvedSourceResources::Merged(merged) => &merged.composite_units,
                };
                for xml in composites.values() {
                    if let Ok(parsed) = parse_xml("composite graphic unit", xml.as_bytes()) {
                        collect_svg_font_paths(parsed.root_element(), src_fonts, &mut used_paths);
                    }
                }
            }
            let page_key = (page.document_index, page_id_key(&page.id));
            if let Ok(annotations_map) = &self.annotations_by_page {
                if let Some(page_annotations) = annotations_map.get(&page_key) {
                    let page_fonts = source_resources[page.path.as_str()].fonts();
                    for annotation in page_annotations {
                        let parsed = parse_xml(
                            &annotation.source_path,
                            self.document.required_entry(&annotation.source_path)?,
                        )?;
                        if let Some(node) = parsed.root_element().children().find(|node| {
                            is_ofd_element(*node, "Annot")
                                && node.attribute("ID") == Some(annotation.id.as_str())
                        }) {
                            collect_svg_font_paths(node, page_fonts, &mut used_paths);
                        }
                    }
                }
            }
            fonts.sort_by_key(|font| {
                !font
                    .embedded_path
                    .as_ref()
                    .is_some_and(|path| used_paths.contains(path))
            });
        }

        let mut seen_paths = HashSet::new();
        let mut definitions = Vec::new();
        let mut total_bytes = 0usize;
        for font in fonts {
            let Some(path) = font.embedded_path else {
                continue;
            };
            if !seen_paths.insert(path.clone()) {
                continue;
            }
            let bytes = self.document.required_entry(&path)?;
            let mime = match bytes.get(..4) {
                Some(b"OTTO") => "font/otf",
                Some(b"\0\x01\0\0" | b"true" | b"ttcf") => "font/ttf",
                _ => continue,
            };
            if total_bytes.saturating_add(bytes.len()) > MAX_SVG_EMBEDDED_FONT_BYTES {
                continue;
            }
            total_bytes += bytes.len();
            definitions.push((path, mime));
        }
        let mut css = String::new();
        let mut families = HashMap::new();
        for (index, (path, mime)) in definitions.into_iter().enumerate() {
            let family = format!("ofd-embedded-font-{index}");
            let encoded = STANDARD.encode(self.document.required_entry(&path)?);
            css.push_str(&format!(
                "@font-face{{font-family:\"{family}\";src:url(\"data:{mime};base64,{encoded}\");}}"
            ));
            families.insert(path, family);
        }
        Ok((css, families))
    }
}

fn build_doc_body_index(
    document: &OfdDocument,
    document_index: usize,
    root_path: String,
) -> Result<DocBodyRenderIndex, OfdError> {
    let parsed = parse_xml(&root_path, document.required_entry(&root_path)?)?;
    let common = descendant(parsed.root_element(), "CommonData")
        .ok_or_else(|| OfdError::Invalid(format!("{root_path} has no CommonData")))?;
    let base_dir = parent_path(&root_path);

    let mut template_defs = BTreeMap::new();
    let mut template_error = None;
    for definition in common
        .children()
        .filter(|node| is_ofd_element(*node, "TemplatePage"))
    {
        let Some(id) = definition.attribute("ID") else {
            continue;
        };
        if template_defs
            .insert(
                resource_id_key(id),
                definition.attribute("BaseLoc").map(str::to_owned),
            )
            .is_some()
            && template_error.is_none()
        {
            template_error = Some(format!("template ID {id} is ambiguous in {root_path}"));
        }
    }
    let templates = match template_error {
        Some(err) => Err(err),
        None => Ok(template_defs),
    };

    let public_res_paths = document.document_resource_paths(&root_path, common, "PublicRes")?;
    let document_res_paths = document.document_resource_paths(&root_path, common, "DocumentRes")?;

    // Fonts follow `PublicRes` -> `DocumentRes` order (matching `OfdDocument::fonts`).
    let mut fonts = Vec::new();
    let mut seen_fonts = HashSet::new();
    for path in public_res_paths.iter().chain(document_res_paths.iter()) {
        for font in document.fonts_in_resource_file(path, document_index)? {
            if seen_fonts.insert(resource_id_key(&font.id)) {
                fonts.push(font);
            }
        }
    }

    // Composites, DrawParams, ColorSpaces, and MultiMedia follow `DocumentRes` -> `PublicRes`.
    let mut composite_units = HashMap::new();
    let mut draw_params = HashMap::new();
    let mut spaces = HashMap::new();
    let mut media = HashMap::new();
    for path in document_res_paths.iter().chain(public_res_paths.iter()) {
        for (id, xml) in document.resource_elements_in_file(path, "CompositeGraphicUnit")? {
            composite_units.entry(resource_id_key(&id)).or_insert(xml);
        }
        for (id, xml) in document.resource_elements_in_file(path, "DrawParam")? {
            draw_params.entry(resource_id_key(&id)).or_insert(xml);
        }
        document.load_color_spaces_in_file(path, &mut spaces)?;
        load_media_in_resource_file(document, path, &mut media)?;
    }

    let default_id = child_text_ofd(common, "DefaultCS");

    let (embedded_font_paths, _) = build_raster_embedded_font_tokens(&fonts);

    Ok(DocBodyRenderIndex {
        root_path,
        base_dir,
        templates,
        fonts,
        embedded_font_paths,
        render_fontdb: OnceLock::new(),
        composite_units,
        draw_params,
        colors: ColorResources { spaces, default_id },
        media,
    })
}

fn decode_image_direct(bytes: &[u8], format: Option<&str>) -> Result<image::RgbaImage, OfdError> {
    if is_jpeg2000(bytes) || format.is_some_and(|v| v.eq_ignore_ascii_case("JPEG2000")) {
        return decode_jpeg2000(bytes).map(|img| img.to_rgba8());
    }
    if bytes.starts_with(&justbig2::header::MAGIC)
        || format.is_some_and(|v| {
            v.eq_ignore_ascii_case("JB2")
                || v.eq_ignore_ascii_case("JBIG2")
                || v.eq_ignore_ascii_case("GBIG2")
        })
    {
        let standalone = bytes.starts_with(&justbig2::header::MAGIC);
        check_jbig2_dimensions(bytes, standalone)?;
        let image = if standalone {
            hayro_jbig2::Image::new(bytes)
        } else {
            hayro_jbig2::Image::new_embedded(bytes, None)
        }
        .map_err(|error| OfdError::Invalid(format!("cannot decode JBIG2 image: {error}")))?;
        let w = image.width();
        let h = image.height();
        let mut samples = bilevel::BilevelSamples::new(w, h)?;
        image
            .decode(&mut samples)
            .map_err(|error| OfdError::Invalid(format!("cannot decode JBIG2 image: {error}")))?;
        let bitmap = samples.finish()?;
        let row_bytes = (w as usize).div_ceil(8);
        let mut rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        for y in 0..(h as usize) {
            let row = &bitmap[y * row_bytes..];
            for x in 0..(w as usize) {
                let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
                let v = if bit != 0 { 255u8 } else { 0u8 };
                let idx = (y * (w as usize) + x) * 4;
                rgba[idx] = v;
                rgba[idx + 1] = v;
                rgba[idx + 2] = v;
                rgba[idx + 3] = 255;
            }
        }
        return image::RgbaImage::from_raw(w, h, rgba)
            .ok_or_else(|| OfdError::Invalid("invalid JBIG2 dimensions".into()));
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| OfdError::Invalid(format!("cannot identify image: {error}")))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader
        .decode()
        .map(|img| img.to_rgba8())
        .map_err(|error| OfdError::Invalid(format!("cannot decode image: {error}")))
}

fn load_media_in_resource_file(
    document: &OfdDocument,
    resource_path: &str,
    target: &mut CachedMediaMap,
) -> Result<(), OfdError> {
    if document.entry(resource_path)?.is_none() {
        return Ok(());
    }
    let bytes = document.required_entry(resource_path)?;
    let resources = parse_xml(resource_path, bytes)?;
    let base = parent_path(resource_path);
    let media_base = match resources.root_element().attribute("BaseLoc") {
        Some(loc) => resolve_resource_base(&base, loc)?,
        None => base,
    };
    let mut local: CachedMediaMap = HashMap::new();
    for media in resources
        .descendants()
        .filter(|node| is_ofd_descendant(*node, resources.root_element(), "MultiMedia"))
    {
        let Some(id) = media.attribute("ID") else {
            continue;
        };
        let key = resource_id_key(id);
        let entry = match descendant(media, "MediaFile").and_then(nonempty_element_text) {
            Some(file_loc) => {
                let path = resolve_path(&media_base, file_loc.as_ref())?;
                let path = document.matching_entry_path(&path)?.unwrap_or(path);
                Ok((path, media.attribute("Format").map(str::to_owned)))
            }
            None => Err(format!("resource {id} has no MediaFile")),
        };
        if let Some(existing) = local.get_mut(&key) {
            if existing.is_ok() {
                *existing = Err(format!(
                    "{resource_path} contains duplicate MultiMedia ID {id}"
                ));
            }
        } else {
            local.insert(key, entry);
        }
    }
    for (key, value) in local {
        target.entry(key).or_insert(value);
    }
    Ok(())
}
