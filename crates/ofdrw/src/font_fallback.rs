//! 为 OFD 里引用但系统中可能没有的字体给出替代字体列表。
//!
//! OFD 常写 `宋体`、`楷体_GB2312`、`Courier New` 这类 Windows 字体名，Linux 上通常没有同名字体。
//! 渲染器找不到时会随便挑一个含该字的字体，宋体文字就会显示成黑体。
//! 这里按字体名判断类别，在原名后面依次列出 Windows、思源、方正、CESI、文鼎和 macOS 上的同类字体，
//! 最后是通用族名。渲染器使用列表里第一个已安装的字体。

/// 字体类别。顺序即判断的优先级：先认出更具体的类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    XiaoBiaoSong,
    FangSong,
    Kai,
    Hei,
    Song,
    LatinSerif,
    LatinSans,
    LatinMono,
}

const XIAO_BIAO_SONG: &[&str] = &[
    "方正小标宋简体",
    "方正小标宋_GBK",
    "FZXiaoBiaoSong-B05S",
    "FZXiaoBiaoSong-B05",
    "CESI小标宋-GB2312",
    "CESI小标宋-GB18030",
    "CESI小标宋-GB13000",
];
const FANG_SONG: &[&str] = &[
    "FangSong",
    "仿宋",
    "FangSong_GB2312",
    "仿宋_GB2312",
    "方正仿宋_GBK",
    "FZFangSong-Z02",
    "CESI仿宋-GB2312",
    "CESI仿宋-GB18030",
    "CESI仿宋-GB13000",
    "STFangsong",
    "华文仿宋",
];
const KAI: &[&str] = &[
    "KaiTi",
    "楷体",
    "KaiTi_GB2312",
    "楷体_GB2312",
    "方正楷体_GBK",
    "FZKai-Z03",
    "CESI楷体-GB2312",
    "CESI楷体-GB18030",
    "CESI楷体-GB13000",
    "STKaiti",
    "华文楷体",
    "AR PL UKai CN",
    "Kaiti SC",
];
const HEI: &[&str] = &[
    "SimHei",
    "黑体",
    "Microsoft YaHei",
    "微软雅黑",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Source Han Sans CN",
    "思源黑体",
    "方正黑体_GBK",
    "FZHei-B01",
    "CESI黑体-GB2312",
    "CESI黑体-GB18030",
    "CESI黑体-GB13000",
    "WenQuanYi Micro Hei",
    "PingFang SC",
    "Heiti SC",
    "STHeiti",
];
const SONG: &[&str] = &[
    "SimSun",
    "宋体",
    "NSimSun",
    "新宋体",
    "Noto Serif CJK SC",
    "Source Han Serif SC",
    "Source Han Serif CN",
    "思源宋体",
    "方正书宋_GBK",
    "FZShuSong-Z01",
    "CESI宋体-GB2312",
    "CESI宋体-GB18030",
    "CESI宋体-GB13000",
    "AR PL UMing CN",
    "Songti SC",
    "STSong",
    "华文宋体",
];
const LATIN_SERIF: &[&str] = &[
    "Times New Roman",
    "Liberation Serif",
    "Tinos",
    "Nimbus Roman",
    "DejaVu Serif",
    "Times",
];
const LATIN_SANS: &[&str] = &[
    "Arial",
    "Liberation Sans",
    "Arimo",
    "Nimbus Sans",
    "Helvetica",
    "DejaVu Sans",
];
const LATIN_MONO: &[&str] = &[
    "Courier New",
    "Liberation Mono",
    "Cousine",
    "Nimbus Mono PS",
    "Courier",
    "DejaVu Sans Mono",
];

impl Category {
    fn of(name: &str) -> Option<Self> {
        let lower = name.trim().to_lowercase();
        // 通用族名和本身已是列表的名称交给渲染器原样处理
        if GENERIC.contains(&lower.as_str()) || lower.contains(',') {
            return None;
        }
        let has = |keys: &[&str]| keys.iter().any(|key| lower.contains(key));
        Some(if has(&["小标宋", "xiaobiaosong"]) {
            Self::XiaoBiaoSong
        } else if has(&["仿宋", "fangsong"]) {
            Self::FangSong
        } else if has(&["楷", "kai"]) {
            Self::Kai
        } else if has(&[
            "黑", "雅黑", "hei", "yahei", "等线", "dengxian", "gothic", "sans cjk", "han sans",
            "pingfang",
        ]) {
            Self::Hei
        } else if has(&[
            "宋",
            "song",
            "sun",
            "明体",
            "ming",
            "serif cjk",
            "han serif",
            "书宋",
        ]) {
            Self::Song
        } else if has(&["courier", "mono", "consolas", "menlo"]) {
            Self::LatinMono
        } else if has(&["times", "roman", "georgia", "serif", "cambria", "garamond"]) {
            Self::LatinSerif
        } else if has(&["arial", "helvetica", "verdana", "tahoma", "calibri", "sans"]) {
            Self::LatinSans
        } else {
            return None;
        })
    }

    /// 本类的替代字体，加上中文文字需要的同风格字体和通用族名
    fn chain(self) -> Vec<&'static str> {
        let parts: &[&[&str]] = match self {
            Self::XiaoBiaoSong => &[XIAO_BIAO_SONG, SONG],
            Self::FangSong => &[FANG_SONG, KAI, SONG],
            Self::Kai => &[KAI, SONG],
            Self::Hei => &[HEI],
            Self::Song => &[SONG],
            Self::LatinSerif => &[LATIN_SERIF, SONG],
            Self::LatinSans => &[LATIN_SANS, HEI],
            Self::LatinMono => &[LATIN_MONO, SONG],
        };
        let generic = match self {
            Self::Hei | Self::LatinSans => "sans-serif",
            Self::LatinMono => "monospace",
            _ => "serif",
        };
        parts
            .iter()
            .flat_map(|part| part.iter().copied())
            .chain([generic])
            .collect()
    }
}

/// CSS `font-family` 列表（未做 XML 转义）。
///
/// `primary` 是 OFD 的字体名，`names` 是 OFD 声明的
/// `FontName`、`FamilyName`，用来判断类别。认不出类别时原样返回 `primary`。
pub(crate) fn svg_font_family_list(primary: &str, names: &[&str]) -> String {
    let Some(category) = names
        .iter()
        .chain([&primary])
        .find_map(|name| Category::of(name))
    else {
        // 认不出类别时保持原样
        return primary.to_owned();
    };
    let mut list: Vec<&str> = Vec::new();
    for name in [primary]
        .into_iter()
        .chain(names.iter().copied())
        .chain(category.chain())
    {
        let name = name.trim();
        if !name.is_empty() && !list.contains(&name) {
            list.push(name);
        }
    }
    list.iter()
        .map(|name| css_family(name))
        .collect::<Vec<_>>()
        .join(", ")
}

const GENERIC: &[&str] = &["serif", "sans-serif", "monospace", "cursive", "fantasy"];

fn css_family(name: &str) -> String {
    if GENERIC.contains(&name) {
        return name.to_owned();
    }
    // 名称放进单引号；名称里的引号和反斜杠用 CSS 转义
    let mut quoted = String::with_capacity(name.len() + 2);
    quoted.push('\'');
    for ch in name.chars() {
        if matches!(ch, '\'' | '\\') {
            quoted.push('\\');
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_ofd_font_names() {
        for (name, category) in [
            ("宋体", Category::Song),
            ("SimSun", Category::Song),
            ("方正小标宋_GBK", Category::XiaoBiaoSong),
            ("楷体_GB2312", Category::Kai),
            ("KaiTi", Category::Kai),
            ("仿宋_GB2312", Category::FangSong),
            ("FangSong", Category::FangSong),
            ("黑体", Category::Hei),
            ("微软雅黑", Category::Hei),
            ("Courier New", Category::LatinMono),
            ("Times New Roman", Category::LatinSerif),
            ("Arial", Category::LatinSans),
        ] {
            assert_eq!(Category::of(name), Some(category), "{name}");
        }
        assert_eq!(Category::of("ofd-embedded-font-3"), None);
        assert_eq!(Category::of("sans-serif"), None);
        assert_eq!(Category::of("serif"), None);
    }

    #[test]
    fn keeps_primary_first_and_ends_with_generic() {
        let list = svg_font_family_list("宋体", &["宋体", "SimSun"]);
        assert!(list.starts_with("'宋体', 'SimSun', 'NSimSun'"), "{list}");
        assert!(
            list.contains("'Noto Serif CJK SC'") && list.ends_with(", serif"),
            "{list}"
        );
        assert_eq!(list.matches("'SimSun'").count(), 1);
    }

    #[test]
    fn embedded_font_falls_back_by_declared_name() {
        let list = svg_font_family_list("ofd-embedded-font-0", &["楷体"]);
        assert!(
            list.starts_with("'ofd-embedded-font-0', '楷体', 'KaiTi'"),
            "{list}"
        );
    }

    #[test]
    fn unknown_names_keep_previous_behaviour() {
        assert_eq!(svg_font_family_list("Local", &["Local"]), "Local");
        assert_eq!(svg_font_family_list("sans-serif", &[]), "sans-serif");
        assert_eq!(
            svg_font_family_list("serif, fallback", &[]),
            "serif, fallback"
        );
    }

    #[test]
    fn quotes_are_escaped() {
        assert_eq!(css_family("a'b\\c"), "'a\\'b\\\\c'");
    }
}
