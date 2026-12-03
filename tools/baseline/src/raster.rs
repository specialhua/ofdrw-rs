//! 用 hayro 栅格化 PDF，并比较位图。

use hayro::hayro_interpret::font::{FontData, FontQuery};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use std::path::Path;
use std::sync::{Arc, OnceLock};

const CHANNEL_THRESHOLD: u8 = 16;

pub struct Bitmap {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Bitmap {
    pub fn from_png(bytes: &[u8]) -> Self {
        let image = image::load_from_memory(bytes)
            .expect("PNG 无效")
            .into_rgba8();
        Self {
            width: image.width() as usize,
            height: image.height() as usize,
            rgba: image.into_raw(),
        }
    }

    /// 超出图像的部分按白色处理
    fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        if x >= self.width || y >= self.height {
            return [255; 3];
        }
        let start = (y * self.width + x) * 4;
        [self.rgba[start], self.rgba[start + 1], self.rgba[start + 2]]
    }

    /// 差异像素百分比。两图左上角对齐。
    pub fn diff(&self, other: &Self) -> f64 {
        // 取整方式不同会差一个像素，不算尺寸差异
        let size = |a: usize, b: usize| {
            if a.abs_diff(b) <= 1 {
                a.min(b)
            } else {
                a.max(b)
            }
        };
        let (width, height) = (
            size(self.width, other.width),
            size(self.height, other.height),
        );
        let mut different = 0usize;
        for y in 0..height {
            for x in 0..width {
                let (a, b) = (self.pixel(x, y), other.pixel(x, y));
                different += usize::from(
                    (0..3).any(|channel| a[channel].abs_diff(b[channel]) > CHANNEL_THRESHOLD),
                );
            }
        }
        100.0 * different as f64 / (width * height).max(1) as f64
    }
}

pub struct Reference(Pdf);

impl Reference {
    pub fn open(path: &Path) -> Option<Self> {
        Self::from_bytes(std::fs::read(path).ok()?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        Pdf::new(bytes).ok().map(Self)
    }

    pub fn page_count(&self) -> usize {
        self.0.pages().len()
    }

    /// 72 dpi
    pub fn page(&self, index: usize) -> Option<Bitmap> {
        let page = self.0.pages().get(index)?;
        let pixmap = hayro::render(
            page,
            &RenderCache::new(),
            settings(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: 1.0,
                y_scale: 1.0,
                bg_color: WHITE,
            },
        );
        Some(Bitmap {
            width: pixmap.width().into(),
            height: pixmap.height().into(),
            rgba: pixmap.data_as_u8_slice().to_vec(),
        })
    }
}

/// 参考 PDF 可能没有内嵌中文字体，用系统里的思源字体代替
fn settings() -> &'static InterpreterSettings {
    static SETTINGS: OnceLock<InterpreterSettings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let load = |family: &str| -> Option<(FontData, u32)> {
            let id = db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                ..Default::default()
            })?;
            db.with_face_data(id, |data, index| {
                (Arc::new(data.to_vec()) as FontData, index)
            })
        };
        let serif = load("Noto Serif CJK SC").or_else(|| load("Songti SC"));
        let sans = load("Noto Sans CJK SC").or_else(|| load("Heiti SC"));
        InterpreterSettings {
            font_resolver: Arc::new(move |query| match query {
                FontQuery::Standard(font) => Some(font.get_font_data()),
                FontQuery::Fallback(query) if query.character_collection.is_some() => {
                    let name =
                        format!("{:?}{:?}", query.post_script_name, query.font_name).to_lowercase();
                    let wants_serif = query.is_serif
                        || ["song", "simsun", "宋", "fang", "kai"]
                            .iter()
                            .any(|key| name.contains(key));
                    if wants_serif {
                        serif.clone().or(sans.clone())
                    } else {
                        sans.clone().or(serif.clone())
                    }
                }
                FontQuery::Fallback(query) => Some(query.pick_standard_font().get_font_data()),
            }),
            ..Default::default()
        }
    })
}

pub fn save_side_by_side(parts: &[&Bitmap], path: &Path) {
    const GAP: usize = 8;
    let width = parts.iter().map(|part| part.width + GAP).sum::<usize>();
    let height = parts.iter().map(|part| part.height).max().unwrap_or(1);
    let mut canvas = image::RgbImage::from_pixel(width as u32, height as u32, image::Rgb([128; 3]));
    let mut left = 0;
    for part in parts {
        for y in 0..part.height {
            for x in 0..part.width {
                canvas.put_pixel((left + x) as u32, y as u32, image::Rgb(part.pixel(x, y)));
            }
        }
        left += part.width + GAP;
    }
    canvas.save(path).expect("无法保存对比图");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: usize, height: usize, value: u8) -> Bitmap {
        Bitmap {
            width,
            height,
            rgba: vec![value; width * height * 4],
        }
    }

    #[test]
    fn diff_counts_pixels_above_threshold() {
        assert_eq!(solid(10, 10, 200).diff(&solid(10, 10, 216)), 0.0);
        assert_eq!(solid(10, 10, 200).diff(&solid(10, 10, 217)), 100.0);
    }

    #[test]
    fn diff_counts_missing_area_but_not_rounding() {
        assert_eq!(solid(10, 10, 0).diff(&solid(10, 5, 0)), 50.0);
        assert_eq!(solid(10, 10, 0).diff(&solid(11, 9, 0)), 0.0);
    }
}
