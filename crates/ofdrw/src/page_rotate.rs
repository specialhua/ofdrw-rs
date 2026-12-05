//! Lossless rigid 90-degree page rotation for OFD documents.
//!
//! OFD (GB/T 33190-2016) has no page-level `/Rotate` metadata attribute like PDF.
//! To rotate a page clockwise without reflowing its contents, this module applies
//! an exact rigid affine transformation to the page canvas (`Area`), all graphic
//! objects (including nested `PageBlock`s, clips, page-relative patterns, and
//! clickable action regions), referenced templates (cloned when shared), page
//! annotations, and document destinations targeting the rotated page.

use super::*;
use std::ops::Range;

impl OfdDocument {
    /// Rotate a page clockwise by a multiple of 90 degrees (`0`, `90`, `180`,
    /// `270`, or any positive/negative multiple of `90`) as a rigid canvas.
    ///
    /// Text, vector paths, images, composite objects, templates, and annotations
    /// keep their exact relative layout; the entire page rotates as one piece.
    /// Signed or integrity-protected documents are rejected because editing
    /// would invalidate signatures.
    pub fn rotate_page(&mut self, index: usize, degrees: i32) -> Result<(), OfdError> {
        if degrees % 90 != 0 {
            return Err(OfdError::Invalid(format!(
                "page rotation must be a multiple of 90 degrees, got {degrees}"
            )));
        }
        let quarter_turns = (degrees.rem_euclid(360) / 90) as u8;
        let pages = self.pages()?;
        let page = pages
            .get(index)
            .ok_or(OfdError::PageIndex {
                index,
                count: pages.len(),
            })?
            .clone();
        self.ensure_unsigned_page(&page)?;
        let physical_box = page
            .physical_box
            .ok_or_else(|| OfdError::Invalid(format!("page {} has no physical box", page.id)))?;
        if !physical_box.iter().all(|v| v.is_finite())
            || physical_box[2] <= 0.0
            || physical_box[3] <= 0.0
        {
            return Err(OfdError::Invalid(format!(
                "page {} has invalid physical dimensions",
                page.id
            )));
        }
        if quarter_turns == 0 {
            return Ok(());
        }

        let rotation = page_rotation_matrix(physical_box, quarter_turns);
        let mut staged = self.clone();

        // 1. Handle referenced template pages (clone any shared template before rotating).
        let template_targets = staged.prepare_page_templates_for_rotation(&page)?;
        for template_path in template_targets {
            staged.rotate_page_or_template_entry(
                &template_path,
                rotation,
                quarter_turns,
                false,
                None,
            )?;
        }

        // 2. Transform the page's own graphic objects, clips, patterns, actions, and Area.
        let new_area = PageArea {
            physical_box: transform_box(rotation, physical_box),
            application_box: page
                .application_box
                .map(|bounds| transform_box(rotation, bounds)),
            content_box: page
                .content_box
                .map(|bounds| transform_box(rotation, bounds)),
            bleed_box: page.bleed_box.map(|bounds| transform_box(rotation, bounds)),
        };
        staged.rotate_page_or_template_entry(
            &page.path,
            rotation,
            quarter_turns,
            true,
            Some(new_area),
        )?;

        // 3. Transform page annotations (appearance boundary, inner graphics, and action regions).
        staged.rotate_page_annotations(&page, rotation, quarter_turns)?;

        // 4. Transform document-level destinations (bookmarks, outlines, document actions)
        //    pointing to this page.
        staged.rotate_document_destinations(&page, physical_box, rotation, quarter_turns)?;

        *self = staged;
        Ok(())
    }

    fn prepare_page_templates_for_rotation(&mut self, page: &PageInfo) -> Result<Vec<String>, OfdError> {
        let page_bytes = self.required_entry(&page.path)?.to_vec();
        let page_source = std::str::from_utf8(&page_bytes).map_err(|error| OfdError::Xml {
            path: page.path.clone(),
            message: error.to_string(),
        })?;
        let parsed_page = parse_xml(&page.path, &page_bytes)?;
        let referenced_templates: Vec<(String, Range<usize>)> = parsed_page
            .root_element()
            .children()
            .filter(|node| is_ofd_element(*node, "Template"))
            .filter_map(|node| {
                let attr = node
                    .attributes()
                    .find(|attr| attr.name() == "TemplateID" && attr.namespace().is_none())?;
                Some((attr.value().to_owned(), attr.range()))
            })
            .collect();
        if referenced_templates.is_empty() {
            return Ok(Vec::new());
        }

        // Count all references to each TemplateID across all pages in the same DocBody.
        let all_pages = self.pages()?;
        let mut ref_counts: HashMap<String, usize> = HashMap::new();
        for other in all_pages
            .iter()
            .filter(|other| other.document_index == page.document_index)
        {
            let bytes = self.required_entry(&other.path)?;
            let doc = parse_xml(&other.path, bytes)?;
            for node in doc
                .root_element()
                .children()
                .filter(|node| is_ofd_element(*node, "Template"))
            {
                if let Some(id) = node.attribute("TemplateID") {
                    *ref_counts.entry(resource_id_key(id)).or_default() += 1;
                }
            }
        }

        let root = self
            .doc_roots()?
            .into_iter()
            .nth(page.document_index)
            .ok_or_else(|| OfdError::Invalid("document index is out of bounds".into()))?;
        let root_dir = parent_path(&root);
        let doc_bytes = self.required_entry(&root)?.to_vec();
        let doc_xml = parse_xml(&root, &doc_bytes)?;
        let common = descendant(doc_xml.root_element(), "CommonData")
            .ok_or_else(|| OfdError::Invalid(format!("{root} has no CommonData")))?;

        let mut template_paths: HashMap<String, (String, Option<String>)> = HashMap::new();
        for node in common
            .children()
            .filter(|node| is_ofd_element(*node, "TemplatePage"))
        {
            if let (Some(id), Some(base_loc)) = (node.attribute("ID"), node.attribute("BaseLoc")) {
                let resolved = resolve_path(&root_dir, base_loc)?;
                template_paths.insert(
                    resource_id_key(id),
                    (resolved, node.attribute("ZOrder").map(str::to_owned)),
                );
            }
        }

        let mut rotated_paths = Vec::with_capacity(referenced_templates.len());
        let mut page_edits: Vec<(Range<usize>, String)> = Vec::new();
        let mut cloned_defs: Vec<(usize, String, Option<String>, Vec<u8>)> = Vec::new();
        let mut next_alloc_id: Option<usize> = None;

        for (template_id, attr_range) in &referenced_templates {
            let key = resource_id_key(template_id);
            let (orig_path, z_order) = template_paths.get(&key).cloned().ok_or_else(|| {
                OfdError::Invalid(format!("template {template_id} is not defined"))
            })?;
            let count = ref_counts.get(&key).copied().unwrap_or(0);
            if count <= 1 {
                rotated_paths.push(orig_path);
                continue;
            }

            // Shared template: clone it into the same directory so PageRes relative paths stay valid.
            let max_id = match next_alloc_id {
                Some(current) => current,
                None => {
                    let max_node = descendant(common, "MaxUnitID").ok_or_else(|| {
                        OfdError::Invalid(format!("{root} has no MaxUnitID"))
                    })?;
                    let declared = element_text(max_node)
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| OfdError::Invalid(format!("{root} has invalid MaxUnitID")))?;
                    declared.max(self.next_id.saturating_sub(1))
                }
            };
            let mut new_id = max_id
                .checked_add(1)
                .ok_or_else(|| OfdError::Limit("object identifier overflow".into()))?;
            let orig_dir = parent_path(&orig_path);
            let mut new_path = if orig_dir.is_empty() {
                format!("Template_rot_{new_id}.xml")
            } else {
                format!("{orig_dir}/Template_rot_{new_id}.xml")
            };
            while self.entries.contains_key(&new_path)
                || cloned_defs.iter().any(|(_, path, _, _)| path == &new_path)
            {
                new_id = new_id
                    .checked_add(1)
                    .ok_or_else(|| OfdError::Limit("object identifier overflow".into()))?;
                new_path = if orig_dir.is_empty() {
                    format!("Template_rot_{new_id}.xml")
                } else {
                    format!("{orig_dir}/Template_rot_{new_id}.xml")
                };
            }
            let orig_bytes = self.required_entry(&orig_path)?.to_vec();
            let (reindexed_bytes, final_id) = reindex_template_ids(&orig_path, &orig_bytes, new_id)?;
            next_alloc_id = Some(final_id);

            cloned_defs.push((new_id, new_path.clone(), z_order, reindexed_bytes));
            page_edits.push((attr_range.clone(), format!("TemplateID=\"{new_id}\"")));
            rotated_paths.push(new_path);
        }

        if !cloned_defs.is_empty() {
            let mut updated_page = page_source.to_owned();
            apply_edits(&mut updated_page, page_edits);
            self.set_structured_entry(&page.path, updated_page.into_bytes())?;

            let doc_source = std::str::from_utf8(&doc_bytes).map_err(|error| OfdError::Xml {
                path: root.clone(),
                message: error.to_string(),
            })?;
            let tag = qualified_tag(doc_source, common)?;
            let prefix = tag_prefix(tag);
            let mut definitions = String::new();
            let max_new_id = next_alloc_id.unwrap_or(0);
            for (new_id, new_path, z_order, reindexed_bytes) in cloned_defs {
                let rel = relative_to_dir(&root_dir, &new_path)?;
                let z_attr = z_order
                    .as_deref()
                    .map(|z| format!(" ZOrder=\"{}\"", escape_xml(z)))
                    .unwrap_or_default();
                definitions.push_str(&format!(
                    "<{prefix}TemplatePage ID=\"{new_id}\"{z_attr} BaseLoc=\"{}\"/>",
                    escape_xml(&rel)
                ));
                self.set_structured_entry(&new_path, reindexed_bytes)?;
            }
            let mut updated_doc = insert_xml_child(doc_source, common, &definitions)?;
            let reparsed = parse_xml(&root, updated_doc.as_bytes())?;
            if let Some(max_node) = descendant(reparsed.root_element(), "CommonData")
                .and_then(|node| descendant(node, "MaxUnitID"))
            {
                let range = element_content_range(max_node, &updated_doc)?;
                updated_doc.replace_range(range, &max_new_id.to_string());
            }
            self.set_structured_entry(&root, updated_doc.into_bytes())?;
            if self.newly_created {
                self.next_id = self.next_id.max(max_new_id.saturating_add(1));
            }
        }

        Ok(rotated_paths)
    }

    fn rotate_page_or_template_entry(
        &mut self,
        entry_path: &str,
        rotation: [f64; 6],
        quarter_turns: u8,
        is_page: bool,
        explicit_area: Option<PageArea>,
    ) -> Result<(), OfdError> {
        let bytes = self.required_entry(entry_path)?.to_vec();
        let source = std::str::from_utf8(&bytes).map_err(|error| OfdError::Xml {
            path: entry_path.to_owned(),
            message: error.to_string(),
        })?;
        let parsed = parse_xml(entry_path, &bytes)?;
        let root = parsed.root_element();

        let mut edits: Vec<(Range<usize>, String)> = Vec::new();

        // Transform graphic objects in every Layer (including nested PageBlocks).
        if let Some(content) = root.children().find(|node| is_ofd_element(*node, "Content")) {
            for layer in content
                .children()
                .filter(|node| is_ofd_element(*node, "Layer"))
            {
                for object in page_block_graphic_objects(layer) {
                    collect_graphic_object_rotation_edits(
                        source,
                        object,
                        rotation,
                        rotation,
                        quarter_turns,
                        &mut edits,
                    )?;
                }
            }
        }

        // Transform page-level Actions' Region coordinates.
        if let Some(actions) = root.children().find(|node| is_ofd_element(*node, "Actions")) {
            collect_actions_region_edits(source, actions, rotation, quarter_turns, &mut edits)?;
        }

        // If this is a template XML with its own <Area>, transform those box elements directly.
        if !is_page {
            if let Some(area) = root.children().find(|node| is_ofd_element(*node, "Area")) {
                collect_area_box_edits(source, area, rotation, &mut edits)?;
            }
        }

        let mut updated = source.to_owned();
        if !edits.is_empty() {
            apply_edits(&mut updated, edits);
            self.set_structured_entry(entry_path, updated.into_bytes())?;
        }

        // For the page itself, write explicit transformed <Area> so inherited
        // Document.xml CommonData/PageArea cannot override the rotated dimensions.
        if is_page {
            if let Some(area) = explicit_area {
                let pages = self.pages()?;
                if let Some(pos) = pages.iter().position(|p| p.path == entry_path) {
                    self.set_page_area(pos, area)?;
                }
            }
        }

        Ok(())
    }

    fn rotate_page_annotations(
        &mut self,
        page: &PageInfo,
        rotation: [f64; 6],
        quarter_turns: u8,
    ) -> Result<(), OfdError> {
        let annotations = self.annotations()?;
        let mut by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for annot in annotations.into_iter().filter(|annot| {
            annot.document_index == page.document_index && same_page_id(&annot.page_id, &page.id)
        }) {
            by_source
                .entry(annot.source_path)
                .or_default()
                .push(annot.id);
        }

        for (source_path, ids) in by_source {
            let bytes = self.required_entry(&source_path)?.to_vec();
            let source = std::str::from_utf8(&bytes).map_err(|error| OfdError::Xml {
                path: source_path.clone(),
                message: error.to_string(),
            })?;
            let parsed = parse_xml(&source_path, &bytes)?;
            let mut edits: Vec<(Range<usize>, String)> = Vec::new();

            for annot in parsed.root_element().children().filter(|node| {
                is_ofd_element(*node, "Annot")
                    && node
                        .attribute("ID")
                        .is_some_and(|id| ids.iter().any(|target| target == id))
            }) {
                if let Some(appearance) = descendant(annot, "Appearance") {
                    if let Some(app_box) = appearance.attribute("Boundary").and_then(parse_box) {
                        let new_app_box = transform_box(rotation, app_box);
                        push_attr_edits(
                            source,
                            appearance,
                            &[("Boundary", Some(format_box(new_app_box)))],
                            &mut edits,
                        )?;
                        let app_rotation = multiply_matrix(
                            translate_matrix(-new_app_box[0], -new_app_box[1]),
                            multiply_matrix(rotation, translate_matrix(app_box[0], app_box[1])),
                        );
                        for object in appearance.descendants().filter(|node| {
                            is_ofd_element(*node, "CompositeObject")
                                || is_ofd_element(*node, "TextObject")
                                || is_ofd_element(*node, "PathObject")
                                || is_ofd_element(*node, "ImageObject")
                        }) {
                            if object.ancestors().any(|ancestor| {
                                is_ofd_element(ancestor, "Clip")
                                    || is_ofd_element(ancestor, "Pattern")
                            }) {
                                continue;
                            }
                            collect_graphic_object_rotation_edits(
                                source,
                                object,
                                app_rotation,
                                rotation,
                                quarter_turns,
                                &mut edits,
                            )?;
                        }
                    }
                }
            }

            if !edits.is_empty() {
                let mut updated = source.to_owned();
                apply_edits(&mut updated, edits);
                self.set_structured_entry(&source_path, updated.into_bytes())?;
            }
        }
        Ok(())
    }

    fn rotate_document_destinations(
        &mut self,
        page: &PageInfo,
        physical_box: [f64; 4],
        rotation: [f64; 6],
        quarter_turns: u8,
    ) -> Result<(), OfdError> {
        let root = self
            .doc_roots()?
            .into_iter()
            .nth(page.document_index)
            .ok_or_else(|| OfdError::Invalid("document index is out of bounds".into()))?;
        let bytes = self.required_entry(&root)?.to_vec();
        let source = std::str::from_utf8(&bytes).map_err(|error| OfdError::Xml {
            path: root.clone(),
            message: error.to_string(),
        })?;
        let parsed = parse_xml(&root, &bytes)?;
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for dest in parsed.root_element().descendants().filter(|node| {
            is_ofd_element(*node, "Dest")
                && node
                    .attribute("PageID")
                    .is_some_and(|id| same_page_id(id, &page.id))
        }) {
            collect_dest_rotation_edits(
                source,
                dest,
                physical_box,
                rotation,
                quarter_turns,
                &mut edits,
            )?;
        }
        if !edits.is_empty() {
            let mut updated = source.to_owned();
            apply_edits(&mut updated, edits);
            self.set_structured_entry(&root, updated.into_bytes())?;
        }
        Ok(())
    }
}

/// Rigid clockwise rotation matrix mapping points from the original page box
/// `[px, py, pw, ph]` into the rotated page box anchored at `(px, py)`.
fn page_rotation_matrix(physical_box: [f64; 4], quarter_turns: u8) -> [f64; 6] {
    let [px, py, pw, ph] = physical_box;
    match quarter_turns % 4 {
        0 => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        // 90 deg CW: x' = px + (ph - (y - py)), y' = py + (x - px)
        1 => [0.0, 1.0, -1.0, 0.0, px + py + ph, py - px],
        // 180 deg: x' = px + (pw - (x - px)), y' = py + (ph - (y - py))
        2 => [-1.0, 0.0, 0.0, -1.0, 2.0 * px + pw, 2.0 * py + ph],
        // 270 deg CW (90 deg CCW): x' = px + (y - py), y' = py + (pw - (x - px))
        _ => [0.0, -1.0, 1.0, 0.0, px - py, py + px + pw],
    }
}

fn translate_matrix(dx: f64, dy: f64) -> [f64; 6] {
    [1.0, 0.0, 0.0, 1.0, dx, dy]
}

fn transform_point(m: [f64; 6], point: [f64; 2]) -> [f64; 2] {
    [
        clean_zero(m[0] * point[0] + m[2] * point[1] + m[4]),
        clean_zero(m[1] * point[0] + m[3] * point[1] + m[5]),
    ]
}

fn transform_box(m: [f64; 6], bounds: [f64; 4]) -> [f64; 4] {
    let [x, y, w, h] = bounds;
    let corners = [
        transform_point(m, [x, y]),
        transform_point(m, [x + w, y]),
        transform_point(m, [x + w, y + h]),
        transform_point(m, [x, y + h]),
    ];
    let min_x = corners.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let min_y = corners.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_x = corners
        .iter()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let max_y = corners
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max);
    [
        clean_zero(min_x),
        clean_zero(min_y),
        clean_zero((max_x - min_x).max(0.0)),
        clean_zero((max_y - min_y).max(0.0)),
    ]
}

fn clean_zero(value: f64) -> f64 {
    if value.abs() < 1e-11 {
        0.0
    } else {
        value
    }
}

fn format_number(value: f64) -> String {
    clean_zero(value).to_string()
}

fn format_box(bounds: [f64; 4]) -> String {
    format!(
        "{} {} {} {}",
        format_number(bounds[0]),
        format_number(bounds[1]),
        format_number(bounds[2]),
        format_number(bounds[3])
    )
}

fn format_ctm(m: [f64; 6]) -> String {
    format!(
        "{} {} {} {} {} {}",
        format_number(m[0]),
        format_number(m[1]),
        format_number(m[2]),
        format_number(m[3]),
        format_number(m[4]),
        format_number(m[5])
    )
}

fn format_point(point: [f64; 2]) -> String {
    format!("{} {}", format_number(point[0]), format_number(point[1]))
}

fn tag_prefix(tag: &str) -> String {
    match tag.rsplit_once(':') {
        Some((prefix, _)) if !prefix.is_empty() => format!("{prefix}:"),
        _ => String::new(),
    }
}

fn relative_to_dir(dir: &str, full_path: &str) -> Result<String, OfdError> {
    if dir.is_empty() {
        return Ok(full_path.to_owned());
    }
    full_path
        .strip_prefix(&format!("{dir}/"))
        .map(str::to_owned)
        .ok_or_else(|| OfdError::Invalid(format!("path {full_path} is outside {dir}")))
}

fn apply_edits(target: &mut String, mut edits: Vec<(Range<usize>, String)>) {
    edits.sort_by(|a, b| b.0.start.cmp(&a.0.start).then_with(|| b.0.end.cmp(&a.0.end)));
    for (range, replacement) in edits {
        target.replace_range(range, &replacement);
    }
}

fn push_attr_edits(
    source: &str,
    node: Node<'_, '_>,
    attrs: &[(&str, Option<String>)],
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), OfdError> {
    let mut inserted = String::new();
    for (name, value) in attrs {
        if let Some(existing) = node
            .attributes()
            .find(|attr| attr.name() == *name && attr.namespace().is_none())
        {
            match value {
                Some(new_val) => {
                    edits.push((existing.range(), format!("{name}=\"{new_val}\"")));
                }
                None => {
                    // Also remove a single leading space when deleting an attribute.
                    let start = existing.range().start;
                    let trimmed_start = if start > 0 && source.as_bytes()[start - 1] == b' ' {
                        start - 1
                    } else {
                        start
                    };
                    edits.push((trimmed_start..existing.range().end, String::new()));
                }
            }
        } else if let Some(new_val) = value {
            inserted.push_str(&format!(" {name}=\"{new_val}\""));
        }
    }
    if !inserted.is_empty() {
        let tag = qualified_tag(source, node)?;
        let at = node.range().start + 1 + tag.len();
        edits.push((at..at, inserted));
    }
    Ok(())
}

fn collect_area_box_edits(
    source: &str,
    area: Node<'_, '_>,
    rotation: [f64; 6],
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), OfdError> {
    for name in ["PhysicalBox", "ApplicationBox", "ContentBox", "BleedBox"] {
        if let Some(box_node) = area.children().find(|node| is_ofd_element(*node, name)) {
            let content = element_text(box_node);
            if let Some(bounds) = parse_box(content.as_ref()) {
                let new_bounds = transform_box(rotation, bounds);
                let range = element_content_range(box_node, source)?;
                edits.push((range, format_box(new_bounds)));
            }
        }
    }
    Ok(())
}

fn collect_graphic_object_rotation_edits(
    source: &str,
    object: Node<'_, '_>,
    space_rotation: [f64; 6],
    page_rotation: [f64; 6],
    quarter_turns: u8,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), OfdError> {
    let old_ctm = match object.attribute("CTM") {
        Some(value) => parse_ctm(value)
            .ok_or_else(|| OfdError::Invalid(format!("invalid CTM: {value}")))?,
        None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };

    let (old_origin, new_origin, boundary_attr) = match object.attribute("Boundary") {
        Some(value) => {
            let bounds = parse_box(value)
                .ok_or_else(|| OfdError::Invalid("graphic object has no valid Boundary".into()))?;
            let rotated = transform_box(space_rotation, bounds);
            (
                [bounds[0], bounds[1]],
                [rotated[0], rotated[1]],
                Some(format_box(rotated)),
            )
        }
        None if is_element(object, "PathObject") => ([0.0, 0.0], [0.0, 0.0], None),
        None => {
            return Err(OfdError::Invalid(
                "graphic object has no valid Boundary".into(),
            ));
        }
    };

    // Preserve exact page-space transform:
    // T(new_origin) * new_ctm = space_rotation * T(old_origin) * old_ctm
    let delta = multiply_matrix(
        translate_matrix(-new_origin[0], -new_origin[1]),
        multiply_matrix(
            space_rotation,
            translate_matrix(old_origin[0], old_origin[1]),
        ),
    );
    let new_ctm = multiply_matrix(delta, old_ctm);

    if let Some(new_boundary) = boundary_attr {
        push_attr_edits(
            source,
            object,
            &[
                ("Boundary", Some(new_boundary)),
                ("CTM", Some(format_ctm(new_ctm))),
            ],
            edits,
        )?;
    } else {
        push_attr_edits(source, object, &[("CTM", Some(format_ctm(new_ctm)))], edits)?;
    }

    // Outer Clips (TransFlag != "true") are evaluated outside the object's CTM
    // in translated-boundary space: T(origin) * Area.CTM * T(shape) * shape.CTM.
    // Multiply each Area.CTM by `delta` so the clip rotates identically with the page.
    for clips in object
        .children()
        .filter(|node| is_ofd_element(*node, "Clips"))
    {
        if clips.attribute("TransFlag") == Some("true") {
            continue;
        }
        for clip in clips
            .children()
            .filter(|node| is_ofd_element(*node, "Clip"))
        {
            for area in clip.children().filter(|node| is_ofd_element(*node, "Area")) {
                let old_area_ctm = match area.attribute("CTM") {
                    Some(value) => parse_ctm(value)
                        .ok_or_else(|| OfdError::Invalid(format!("invalid clip CTM: {value}")))?,
                    None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                };
                let new_area_ctm = multiply_matrix(delta, old_area_ctm);
                push_attr_edits(
                    source,
                    area,
                    &[("CTM", Some(format_ctm(new_area_ctm)))],
                    edits,
                )?;
            }
        }
    }

    // Patterns with RelativeTo="Page" define their CTM in page coordinates.
    for color_parent in object.children().filter(|node| {
        is_ofd_element(*node, "FillColor")
            || is_ofd_element(*node, "StrokeColor")
            || is_ofd_element(*node, "Border")
    }) {
        let color_nodes: Vec<Node<'_, '_>> = if is_ofd_element(color_parent, "Border") {
            color_parent
                .children()
                .filter(|node| is_ofd_element(*node, "BorderColor"))
                .collect()
        } else {
            vec![color_parent]
        };
        for color in color_nodes {
            for pattern in color
                .children()
                .filter(|node| is_ofd_element(*node, "Pattern"))
            {
                if pattern
                    .attribute("RelativeTo")
                    .is_some_and(|v| v.eq_ignore_ascii_case("Page"))
                {
                    let old_pat = match pattern.attribute("CTM") {
                        Some(value) => parse_ctm(value).ok_or_else(|| {
                            OfdError::Invalid(format!("invalid Pattern CTM: {value}"))
                        })?,
                        None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    };
                    let new_pat = multiply_matrix(page_rotation, old_pat);
                    push_attr_edits(
                        source,
                        pattern,
                        &[("CTM", Some(format_ctm(new_pat)))],
                        edits,
                    )?;
                }
            }
        }
    }

    // Object-level Actions (Regions are in page mm coordinates).
    for actions in object
        .children()
        .filter(|node| is_ofd_element(*node, "Actions"))
    {
        collect_actions_region_edits(source, actions, page_rotation, quarter_turns, edits)?;
    }

    Ok(())
}

fn collect_actions_region_edits(
    source: &str,
    actions: Node<'_, '_>,
    page_rotation: [f64; 6],
    quarter_turns: u8,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), OfdError> {
    for action in actions
        .children()
        .filter(|node| is_ofd_element(*node, "Action"))
    {
        for region in action
            .children()
            .filter(|node| is_ofd_element(*node, "Region"))
        {
            for area in region
                .children()
                .filter(|node| is_ofd_element(*node, "Area"))
            {
                if let Some(start) = area.attribute("Start").and_then(parse_numbers::<2>) {
                    let rotated = transform_point(page_rotation, start);
                    push_attr_edits(source, area, &[("Start", Some(format_point(rotated)))], edits)?;
                }
                for cmd in area.children().filter(|node| node.is_element()) {
                    let mut updates: Vec<(&str, Option<String>)> = Vec::new();
                    for attr_name in ["Point1", "Point2", "Point3", "EndPoint"] {
                        if let Some(pt) = cmd.attribute(attr_name).and_then(parse_numbers::<2>) {
                            updates.push((
                                attr_name,
                                Some(format_point(transform_point(page_rotation, pt))),
                            ));
                        }
                    }
                    if is_ofd_element(cmd, "Arc") {
                        if let Some(angle) = cmd
                            .attribute("RotationAngle")
                            .and_then(|v| v.parse::<f64>().ok())
                            .filter(|v| v.is_finite())
                        {
                            let rotated_angle =
                                (angle + f64::from(quarter_turns) * 90.0).rem_euclid(360.0);
                            updates.push(("RotationAngle", Some(format_number(rotated_angle))));
                        }
                    }
                    if !updates.is_empty() {
                        push_attr_edits(source, cmd, &updates, edits)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_dest_rotation_edits(
    source: &str,
    dest: Node<'_, '_>,
    physical_box: [f64; 4],
    rotation: [f64; 6],
    quarter_turns: u8,
    edits: &mut Vec<(Range<usize>, String)>,
) -> Result<(), OfdError> {
    let Some(page_id) = dest.attribute("PageID") else {
        return Ok(());
    };
    let kind = dest.attribute("Type").unwrap_or("Fit");
    let parse_opt = |name: &str| {
        dest.attribute(name)
            .map(Cow::Borrowed)
            .or_else(|| {
                dest.children()
                    .find(|node| is_ofd_element(*node, name))
                    .map(element_text)
            })
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let [px, py, pw, ph] = physical_box;
    let mut updated = DestinationInfo {
        page_id: page_id.to_owned(),
        kind: kind.to_owned(),
        left: parse_opt("Left"),
        top: parse_opt("Top"),
        right: parse_opt("Right"),
        bottom: parse_opt("Bottom"),
        zoom: parse_opt("Zoom"),
    };
    let mut changed = false;
    match kind {
        "XYZ" => {
            if updated.left.is_some() || updated.top.is_some() {
                let p = transform_point(
                    rotation,
                    [updated.left.unwrap_or(px), updated.top.unwrap_or(py)],
                );
                updated.left = Some(p[0]);
                updated.top = Some(p[1]);
                changed = true;
            }
        }
        "FitR" => {
            if let (Some(l), Some(t), Some(r), Some(b)) =
                (updated.left, updated.top, updated.right, updated.bottom)
            {
                let min_x = l.min(r);
                let min_y = t.min(b);
                let bounds = [min_x, min_y, (r - l).abs(), (b - t).abs()];
                let rot = transform_box(rotation, bounds);
                updated.left = Some(rot[0]);
                updated.top = Some(rot[1]);
                updated.right = Some(clean_zero(rot[0] + rot[2]));
                updated.bottom = Some(clean_zero(rot[1] + rot[3]));
                changed = true;
            }
        }
        "FitH" => {
            if let Some(top) = updated.top {
                match quarter_turns % 4 {
                    1 => {
                        updated.kind = "FitV".into();
                        updated.top = None;
                        updated.left = Some(clean_zero(px + py + ph - top));
                        changed = true;
                    }
                    2 => {
                        updated.top = Some(clean_zero(2.0 * py + ph - top));
                        changed = true;
                    }
                    3 => {
                        updated.kind = "FitV".into();
                        updated.top = None;
                        updated.left = Some(clean_zero(px - py + top));
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        "FitV" => {
            if let Some(left) = updated.left {
                match quarter_turns % 4 {
                    1 => {
                        updated.kind = "FitH".into();
                        updated.left = None;
                        updated.top = Some(clean_zero(py - px + left));
                        changed = true;
                    }
                    2 => {
                        updated.left = Some(clean_zero(2.0 * px + pw - left));
                        changed = true;
                    }
                    3 => {
                        updated.kind = "FitH".into();
                        updated.left = None;
                        updated.top = Some(clean_zero(py + px + pw - left));
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if changed {
        let tag = qualified_tag(source, dest)?;
        let prefix = tag_prefix(tag);
        let replacement = destination_xml(&updated, &prefix);
        edits.push((dest.range(), replacement));
    }
    Ok(())
}

/// Reassign every `ID` attribute inside a cloned template XML so it never collides
/// with the original template's object IDs in the same `DocBody`.
fn reindex_template_ids(
    path: &str,
    bytes: &[u8],
    start_id: usize,
) -> Result<(Vec<u8>, usize), OfdError> {
    let source = std::str::from_utf8(bytes).map_err(|error| OfdError::Xml {
        path: path.to_owned(),
        message: error.to_string(),
    })?;
    let parsed = parse_xml(path, bytes)?;
    let mut next_id = start_id;
    let mut edits = Vec::new();
    for node in parsed.root_element().descendants().filter(|n| n.is_element()) {
        if let Some(id_attr) = node
            .attributes()
            .find(|attr| attr.name() == "ID" && attr.namespace().is_none())
        {
            next_id = next_id
                .checked_add(1)
                .ok_or_else(|| OfdError::Limit("object identifier overflow".into()))?;
            edits.push((id_attr.range(), format!("ID=\"{next_id}\"")));
        }
    }
    if edits.is_empty() {
        return Ok((bytes.to_vec(), start_id));
    }
    let mut updated = source.to_owned();
    apply_edits(&mut updated, edits);
    Ok((updated.into_bytes(), next_id))
}
