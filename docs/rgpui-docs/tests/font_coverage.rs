//! 守卫：文档站的中文子集必须覆盖应用里可能出现的汉字。
//!
//! canvas 与 DOM 覆盖层共用同一份 Noto Sans SC 子集。子集漏字时，浏览器会回退到
//! 系统字体：同一个标题里会出现字形不一致，且 canvas 测宽与浏览器实际绘制宽度
//! 不一致，按钮文字会被裁切。新增页面文案后请运行
//! `uv run --with fonttools python tools/gen_font_subset.py` 重新生成子集。

use std::path::{Path, PathBuf};

/// 递归收集目录下的 Rust 源码文件。
fn collect_rs(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

/// 只检查汉字与中文标点：emoji、拉丁扩展等由其它字体负责。
fn needs_cjk(ch: char) -> bool {
    matches!(ch, '\u{3000}'..='\u{303f}' | '\u{4e00}'..='\u{9fff}')
}

#[test]
fn cjk_font_subset_covers_all_source_text() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let font = include_bytes!("../assets/fonts/NotoSansSC-Regular-subset.ttf");
    let face = ttf_parser::Face::parse(font, 0).expect("CJK 字体子集解析失败");

    let mut files = Vec::new();
    collect_rs(&root.join("src"), &mut files);
    collect_rs(&root.join("../../crates/rgpui/src"), &mut files);
    collect_rs(&root.join("../../crates/rgpui-platform/src"), &mut files);
    collect_rs(&root.join("../../crates/rgpui-web/src"), &mut files);
    assert!(!files.is_empty(), "没有收集到源码文件，守卫路径配置有误");

    let mut missing = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).expect("源码不是合法 UTF-8");
        for ch in text.chars().filter(|ch| needs_cjk(*ch)) {
            if face.glyph_index(ch).is_none() {
                missing.push(format!("{}: '{}' U+{:04X}", file.display(), ch, ch as u32));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "CJK 字体子集缺少 {} 个字，请运行 tools/gen_font_subset.py 重新生成：\n{}",
        missing.len(),
        missing.join("\n")
    );
}
