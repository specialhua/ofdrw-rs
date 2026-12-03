//! 把 ofdrw-rs 的渲染结果与参考 PDF 逐页比较，并记录耗时。
//!
//! 用法：
//!   ofdrw-baseline 数据目录 [--check 分数文件] [--write 分数文件] [--only 名称片段]
//!
//! 指标与上游 PDFRegressionTest 一致：72 dpi，任一通道差值大于 16 的像素占比。

mod raster;

use raster::{Bitmap, Reference};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

const DPI: f64 = 72.0;
/// 与应用预览一致，只用来计时
const TIMING_DPI: f64 = 144.0;
const MAX_PAGES: usize = 10;
/// 上游回归阈值，差异像素百分比
const GOAL: f64 = 0.5;
/// 比已记录分数高出这么多（百分点）才算变差
const TOLERANCE: f64 = 0.1;

/// 各路径对各参考的差异百分比（页平均），缺失或失败为 None
#[derive(Clone, Default)]
struct Score {
    java_png: Option<f64>,
    java_pdf: Option<f64>,
    reader_png: Option<f64>,
    reader_pdf: Option<f64>,
}

impl Score {
    const NAMES: [&'static str; 4] = ["java_png", "java_pdf", "reader_png", "reader_pdf"];

    fn values(&self) -> [Option<f64>; 4] {
        [
            self.java_png,
            self.java_pdf,
            self.reader_png,
            self.reader_pdf,
        ]
    }
}

struct Outcome {
    name: String,
    score: Score,
    pages: usize,
    open_ms: f64,
    first_ms: f64,
    page_ms: f64,
    slowest_ms: f64,
    pdf_ms: f64,
    errors: Vec<String>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let data = PathBuf::from(args.next().expect("缺少数据目录"));
    let (mut check, mut write, mut only) = (None, None, None);
    while let Some(flag) = args.next() {
        let value = args.next();
        match flag.as_str() {
            "--check" => check = value,
            "--write" => write = value,
            "--only" => only = value,
            other => panic!("未知参数 {other}"),
        }
    }

    let mut samples: Vec<_> = std::fs::read_dir(data.join("samples"))
        .expect("没有样本，先运行 prepare.sh")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            only.as_ref()
                .is_none_or(|only| path.to_string_lossy().contains(only.as_str()))
        })
        .collect();
    samples.sort();
    let diff_dir = data.join("diff");
    std::fs::create_dir_all(&diff_dir).unwrap();

    // 先加载一次系统字体，单独计时，不算进第一份样本
    let started = Instant::now();
    if let Some(path) = samples.first() {
        if let Ok(doc) = ofdrw::OfdDocument::open(path) {
            let _ = doc.page_png(0, DPI);
        }
    }
    let warmup_ms = ms(started);

    let outcomes: Vec<_> = samples
        .iter()
        .map(|path| run(path, &data, &diff_dir))
        .collect();
    let java_ms = read_java_times(&data.join("java/java.tsv"));
    let report = report(&outcomes, &java_ms, warmup_ms);
    worst_sheet(&outcomes, &diff_dir, &data.join("worst.jpg"));
    std::fs::write(data.join("report.md"), &report).unwrap();
    print!("{report}");

    if let Some(path) = write {
        std::fs::write(path, serialize(&outcomes)).unwrap();
    }
    if let Some(path) = check {
        let recorded = parse(&std::fs::read_to_string(&path).expect("无法读取分数文件"));
        let worse = regressions(&outcomes, &recorded, only.is_none());
        if !worse.is_empty() {
            eprintln!("\n与 {path} 相比变差：\n{}", worse.join("\n"));
            std::process::exit(1);
        }
        eprintln!("\n没有变差的样本");
    }
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn run(path: &Path, data: &Path, diff_dir: &Path) -> Outcome {
    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
    let mut out = Outcome {
        name: name.clone(),
        score: Score::default(),
        pages: 0,
        open_ms: 0.0,
        first_ms: 0.0,
        page_ms: 0.0,
        slowest_ms: 0.0,
        pdf_ms: 0.0,
        errors: Vec::new(),
    };
    let started = Instant::now();
    let doc = match ofdrw::OfdDocument::open(path).and_then(|doc| Ok((doc.pages()?.len(), doc))) {
        Ok((pages, doc)) => {
            out.pages = pages;
            doc
        }
        Err(error) => {
            out.errors.push(format!("打开失败：{error}"));
            return out;
        }
    };
    out.open_ms = ms(started);

    let compared = out.pages.min(MAX_PAGES);
    let mut times = Vec::new();
    for index in 0..compared {
        let started = Instant::now();
        if let Err(error) = doc.page_png(index, TIMING_DPI) {
            out.errors
                .push(format!("第 {} 页出图失败：{error}", index + 1));
        }
        times.push(ms(started));
    }
    out.first_ms = times.first().copied().unwrap_or_default();
    out.page_ms = times.iter().sum::<f64>() / times.len().max(1) as f64;
    out.slowest_ms = times.iter().copied().fold(0.0, f64::max);

    let started = Instant::now();
    let pdf = match doc.to_pdf() {
        Ok(bytes) => Reference::from_bytes(bytes),
        Err(error) => {
            out.errors.push(format!("导出 PDF 失败：{error}"));
            None
        }
    };
    out.pdf_ms = ms(started);

    let png: Vec<Option<Bitmap>> = (0..compared)
        .map(|index| {
            doc.page_png(index, DPI)
                .ok()
                .map(|bytes| Bitmap::from_png(&bytes))
        })
        .collect();
    let pdf: Vec<Option<Bitmap>> = (0..compared)
        .map(|index| pdf.as_ref().and_then(|pdf| pdf.page(index)))
        .collect();

    for kind in ["java", "reader"] {
        let Some(reference) = Reference::open(&data.join(kind).join(format!("{name}.pdf"))) else {
            continue;
        };
        if reference.page_count() != out.pages {
            out.errors.push(format!(
                "页数不同：{kind} {}，Rust {}",
                reference.page_count(),
                out.pages
            ));
        }
        let pages: Vec<_> = (0..compared).map(|index| reference.page(index)).collect();
        let png_score = average(&pages, &png);
        let pdf_score = average(&pages, &pdf);
        if kind == "java" {
            (out.score.java_png, out.score.java_pdf) = (png_score, pdf_score);
        } else {
            (out.score.reader_png, out.score.reader_pdf) = (png_score, pdf_score);
        }
        // 差得最多的一页存成“参考 | 直接出图 | 导出 PDF”三联图
        let worst = (0..compared)
            .filter_map(|index| Some((index, pages[index].as_ref()?.diff(png[index].as_ref()?))))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((index, _)) = worst {
            let parts: Vec<_> = [&pages[index], &png[index], &pdf[index]]
                .into_iter()
                .flatten()
                .collect();
            raster::save_side_by_side(&parts, &diff_dir.join(format!("{name}.{kind}.png")));
        }
    }
    out
}

/// 各页差异的平均值。参考有这一页而结果没有时按 100% 计。
/// 把 java_png 最差的几份样本的三联图缩小后拼成一张，供快速检查
fn worst_sheet(outcomes: &[Outcome], diff_dir: &Path, target: &Path) {
    const COUNT: usize = 8;
    const WIDTH: u32 = 900;
    let mut sorted: Vec<_> = outcomes
        .iter()
        .filter(|out| out.score.java_png.is_some())
        .collect();
    sorted.sort_by(|a, b| {
        b.score
            .java_png
            .unwrap()
            .total_cmp(&a.score.java_png.unwrap())
    });
    let parts: Vec<_> = sorted
        .iter()
        .take(COUNT)
        .filter_map(|out| image::open(diff_dir.join(format!("{}.java.png", out.name))).ok())
        .map(|image| {
            image
                .resize(WIDTH, WIDTH, image::imageops::FilterType::Triangle)
                .into_rgb8()
        })
        .collect();
    let height = parts.iter().map(|part| part.height() + 8).sum::<u32>();
    if parts.is_empty() {
        return;
    }
    let mut sheet = image::RgbImage::from_pixel(WIDTH, height, image::Rgb([0; 3]));
    let mut top = 0;
    for part in &parts {
        image::imageops::replace(&mut sheet, part, 0, i64::from(top));
        top += part.height() + 8;
    }
    sheet.save(target).expect("无法保存拼图");
}

fn average(expected: &[Option<Bitmap>], actual: &[Option<Bitmap>]) -> Option<f64> {
    let diffs: Vec<f64> = expected
        .iter()
        .zip(actual)
        .filter_map(|(expected, actual)| {
            let expected = expected.as_ref()?;
            Some(
                actual
                    .as_ref()
                    .map_or(100.0, |actual| expected.diff(actual)),
            )
        })
        .collect();
    (!diffs.is_empty()).then(|| diffs.iter().sum::<f64>() / diffs.len() as f64)
}

fn read_java_times(path: &Path) -> BTreeMap<String, (f64, String)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut cells = line.splitn(3, '\t');
            Some((
                cells.next()?.to_owned(),
                (cells.next()?.parse().ok()?, cells.next()?.to_owned()),
            ))
        })
        .collect()
}

fn cell(value: Option<f64>) -> String {
    value.map_or("-".into(), |value| format!("{value:.2}"))
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or_default()
}

fn report(outcomes: &[Outcome], java: &BTreeMap<String, (f64, String)>, warmup_ms: f64) -> String {
    let mut text = String::from("# 渲染对比\n\n差异为像素百分比，越低越好；目标 ≤ 0.5。\n\n| 指标 | 样本 | 达标 | 中位数 | 平均 |\n|---|---|---|---|---|\n");
    for (index, name) in Score::NAMES.iter().enumerate() {
        let values: Vec<f64> = outcomes
            .iter()
            .filter_map(|out| out.score.values()[index])
            .collect();
        let passed = values.iter().filter(|value| **value <= GOAL).count();
        let mean = values.iter().sum::<f64>() / values.len().max(1) as f64;
        let _ = writeln!(
            text,
            "| {name} | {} | {passed} | {:.2} | {mean:.2} |",
            values.len(),
            median(values.clone())
        );
    }
    let column = |get: fn(&Outcome) -> f64| median(outcomes.iter().map(get).collect());
    let slowest = outcomes
        .iter()
        .max_by(|a, b| a.slowest_ms.total_cmp(&b.slowest_ms));
    let _ = writeln!(
        text,
        "\n## 耗时（毫秒，中位数）\n\n字体加载和首份样本预热 {warmup_ms:.0}；打开 {:.1}；首页 {:.1}；每页 {:.1}；导出 PDF {:.1}；Java 转 PDF {:.1}\n",
        column(|out| out.open_ms),
        column(|out| out.first_ms),
        column(|out| out.page_ms),
        column(|out| out.pdf_ms),
        median(java.values().map(|(ms, _)| *ms).collect()),
    );
    if let Some(out) = slowest {
        let _ = writeln!(text, "最慢的一页：{:.0}（{}）\n", out.slowest_ms, out.name);
    }
    text += "## 明细\n\n按 java_png 从差到好。\n\n| 样本 | 页 | java_png | java_pdf | reader_png | reader_pdf | 每页 ms | 最慢 ms | 导出 ms | Java ms |\n|---|---|---|---|---|---|---|---|---|---|\n";
    let mut sorted: Vec<_> = outcomes.iter().collect();
    sorted.sort_by(|a, b| {
        b.score
            .java_png
            .unwrap_or(-1.0)
            .total_cmp(&a.score.java_png.unwrap_or(-1.0))
    });
    for out in sorted {
        let [a, b, c, d] = out.score.values().map(cell);
        let java = java
            .get(&out.name)
            .map_or("-".into(), |(ms, _)| format!("{ms:.0}"));
        let _ = writeln!(
            text,
            "| {} | {} | {a} | {b} | {c} | {d} | {:.0} | {:.0} | {:.0} | {java} |",
            out.name, out.pages, out.page_ms, out.slowest_ms, out.pdf_ms
        );
    }
    text += "\n## 错误\n\n";
    for out in outcomes {
        for error in &out.errors {
            let _ = writeln!(text, "- {}：{error}", out.name);
        }
    }
    for (name, (_, status)) in java.iter().filter(|(_, (_, status))| status != "ok") {
        let _ = writeln!(text, "- {name}：Java {status}");
    }
    text
}

fn serialize(outcomes: &[Outcome]) -> String {
    let mut text = format!("sample\t{}\terrors\n", Score::NAMES.join("\t"));
    for out in outcomes {
        let _ = writeln!(
            text,
            "{}\t{}\t{}",
            out.name,
            out.score.values().map(cell).join("\t"),
            out.errors.len()
        );
    }
    text
}

type Recorded = BTreeMap<String, (Vec<Option<f64>>, usize)>;

fn parse(text: &str) -> Recorded {
    text.lines()
        .skip(1)
        .map(|line| {
            let cells: Vec<_> = line.split('\t').collect();
            let errors = cells[5].parse().expect("错误数");
            (
                cells[0].to_owned(),
                (
                    cells[1..5].iter().map(|cell| cell.parse().ok()).collect(),
                    errors,
                ),
            )
        })
        .collect()
}

fn regressions(outcomes: &[Outcome], recorded: &Recorded, complete: bool) -> Vec<String> {
    let mut worse = Vec::new();
    for out in outcomes {
        let Some((scores, errors)) = recorded.get(&out.name) else {
            worse.push(format!("{}：没有记录的分数，用 --write 更新", out.name));
            continue;
        };
        if out.errors.len() > *errors {
            worse.push(format!(
                "{}：错误 {errors} → {}：{}",
                out.name,
                out.errors.len(),
                out.errors.join("；")
            ));
        }
        for ((name, old), new) in Score::NAMES.iter().zip(scores).zip(out.score.values()) {
            match (old, new) {
                (Some(old), Some(new)) if new > old + TOLERANCE => {
                    worse.push(format!("{} {name}：{old:.2} → {new:.2}", out.name));
                }
                (Some(old), None) => worse.push(format!("{} {name}：{old:.2} → 无结果", out.name)),
                _ => {}
            }
        }
    }
    if complete {
        for name in recorded
            .keys()
            .filter(|name| !outcomes.iter().any(|out| out.name == **name))
        {
            worse.push(format!("{name}：样本缺失"));
        }
    }
    worse
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(java_png: Option<f64>, errors: usize) -> Outcome {
        Outcome {
            name: "a".into(),
            score: Score {
                java_png,
                ..Score::default()
            },
            pages: 1,
            open_ms: 0.0,
            first_ms: 0.0,
            page_ms: 0.0,
            slowest_ms: 0.0,
            pdf_ms: 0.0,
            errors: vec!["x".into(); errors],
        }
    }

    #[test]
    fn detects_regressions_after_round_trip() {
        let recorded = parse(&serialize(&[outcome(Some(1.0), 0)]));
        assert!(regressions(&[outcome(Some(1.05), 0)], &recorded, true).is_empty());
        assert!(regressions(&[outcome(Some(0.2), 0)], &recorded, true).is_empty());
        assert_eq!(
            regressions(&[outcome(Some(1.2), 0)], &recorded, true).len(),
            1
        );
        assert_eq!(regressions(&[outcome(None, 1)], &recorded, true).len(), 2);
        assert_eq!(regressions(&[], &recorded, true).len(), 1);
        assert!(regressions(&[], &recorded, false).is_empty());
    }
}
