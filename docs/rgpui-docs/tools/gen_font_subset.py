"""重新生成文档站使用的 Noto Sans SC 字体子集。

文档站的 canvas 文本与 DOM 覆盖层必须使用同一份中文字体：
canvas 用 ttf-parser 测量并排版，DOM 用 @font-face 绘制。后者缺字时会回退到
系统字体，造成同一个标题里部分汉字字形不一致，并让 rgpui 测出的按钮宽度
小于浏览器实际绘制宽度，进而出现文字被裁切。因此子集必须覆盖应用里所有
可能出现的中文字，不能只挑几个示例字。

用法（需要 fontTools）：

    uv run --with fonttools python tools/gen_font_subset.py

或者：

    pip install fonttools brotli
    python tools/gen_font_subset.py

新增页面/组件文案后要重跑本脚本，并提交更新后的 ttf。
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
]
FULL_FONT = REPO / "assets/fonts/noto-sans-sc/NotoSansSC-Regular.ttf"
OUTPUT = ROOT / "assets/fonts/NotoSansSC-Regular-subset.ttf"

# 运行时拼接、浏览器提示等不在源码字面量里的字符。
EXTRA = "　·—…“”‘’、。，；：？！（）《》〈〉「」『』【】—–〜・※"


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
