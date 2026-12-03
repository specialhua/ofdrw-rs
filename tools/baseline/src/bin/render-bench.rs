//! 逐页出图计时：render-bench [次数] 文件...
//! 每页最多算前 10 页，144 dpi，单位毫秒。第一轮包含字体加载等一次性开销，之后几轮反映翻页速度。
use std::time::Instant;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let rounds = match args.first().and_then(|a| a.parse::<usize>().ok()) {
        Some(n) => {
            args.remove(0);
            n
        }
        None => 3,
    };
    for path in &args {
        let started = Instant::now();
        let doc = ofdrw::OfdDocument::open(path).expect("无法打开");
        let pages = doc.pages().expect("无法读取页面").len();
        let open = started.elapsed().as_secs_f64() * 1000.0;
        let name = std::path::Path::new(path)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut line = format!("{name:<50} 打开 {open:6.1}");
        for round in 0..rounds {
            let started = Instant::now();
            for index in 0..pages.min(10) {
                doc.page_rgba(index, 144.0).expect("出图失败");
            }
            let per_page = started.elapsed().as_secs_f64() * 1000.0 / pages.min(10) as f64;
            line += &format!(" 第{}轮每页 {per_page:6.1}", round + 1);
        }
        println!("{line}");
    }
}
