"""重新生成 rgpui-story Web 端使用的 Noto Sans SC 字体子集。

canvas 文本与 DOM 覆盖层共用同一份中文字体：子集漏字时浏览器会回退到系统字体，
同一标题里会出现字形不一致，且 canvas 测宽与 DOM 实际绘制宽度不一致导致文字被裁切。
因此子集必须覆盖故事应用及所依赖 crate 源码里可能出现的全部中文字符。

用法（需要 fontTools）：

    cd examples/rgpui_story
    uv run --with fonttools python tools/gen_font_subset.py
"""

import pathlib

from fontTools import subset

ROOT = pathlib.Path(__file__).resolve().parent.parent
REPO = ROOT.parent.parent
SOURCE_DIRS = [
    ROOT / "src",
    REPO / "crates/rgpui/src",
    REPO / "crates/rgpui-platform/src",
    REPO / "crates/rgpui-web/src",
    REPO / "crates/rgpui-render/src",
    REPO / "crates/rgpui-3d/src",
    REPO / "crates/rgpui-markdown/src",
]
FULL_FONT = REPO / "assets/fonts/noto-sans-sc/NotoSansSC-Regular.ttf"
OUTPUT = ROOT / "fonts/NotoSansSC-Regular-subset.ttf"

# 运行时拼接、浏览器提示等不在源码字面量里的字符。
EXTRA = "　·—…“”‘’、。，；：？！（）《》〈〉「」『』【】–〜・※"


def main() -> None:
    chars = set(EXTRA)
    for directory in SOURCE_DIRS:
        for path in directory.rglob("*.rs"):
            chars.update(path.read_text(encoding="utf-8"))

    options = subset.Options()
    options.name_IDs = ["*"]
    options.layout_features = ["*"]
    options.hinting = False
    font = subset.load_font(str(FULL_FONT), options)
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(font)
    subset.save_font(font, str(OUTPUT), options)
    print(f"已生成 {OUTPUT}（{len(chars)} 个字符，{OUTPUT.stat().st_size} 字节）")


if __name__ == "__main__":
    main()
