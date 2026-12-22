#!/usr/bin/env python3
"""tui-smoke —— 交互控制台（TUI）端到端冒烟：用 `RGPUI_TUI_AUTO_KEYS` 注入真实按键。

每个场景在独立临时目录启动 `rgpui tui`（非 TTY 文本模式），按 `RGPUI_TUI_AUTO_KEYS`
脚本依次注入方向键 / 文本输入 / 滚轮 / 等待，最后按 `q` 或回车显式退出：
脚本走的是真实窗口派发链路（焦点、按键、鼠标滚轮、重绘、后台线程），
断言画面里的关键文案与命令实际落盘结果。

    python scripts/tui-smoke.py                     # 构建并跑全部场景
    python scripts/tui-smoke.py --no-build          # 复用 target/debug/rgpui
    python scripts/tui-smoke.py -s scene_help_scroll

退出码：0 全部通过 / 1 有场景失败 / 2 用法或环境错误。
失败场景的完整输出写到 `target/tui-smoke/<场景名>.log` 便于排查。
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001 - 老版本 Python 没有 reconfigure
    pass

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN = ROOT / "target" / "debug" / ("rgpui.exe" if os.name == "nt" else "rgpui")
LOG_DIR = ROOT / "target" / "tui-smoke"
# 脚本显式退出；给一个足够大的兜底定时，避免按键脚本失效时进程永远挂着。
AUTO_QUIT_MS = 60000

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
# 文本模式用空格/制表符定位，缺空格处会把底色填成框线字符；匹配文案时一并去掉。
FILLER_RE = re.compile(r"[\s─│┌┐└┘├┤┬┴┼━┃╋═║╔╗╚╝╠╣╦╩╬]+")


def strip_ansi(text: str) -> str:
    """去掉 CSI 序列与 NUL，保留可读文本。"""
    return ANSI_RE.sub("", text).replace("\x00", "")


def squash(text: str) -> str:
    """拼成连续串便于匹配被文本模式打散的文案。"""
    return FILLER_RE.sub("", strip_ansi(text))


def expect(sq: str, *needles: str) -> None:
    """断言连续串里包含全部标记。"""
    for needle in needles:
        if needle not in sq:
            raise AssertionError(f"画面 / 输出缺少标记：{needle!r}")


def make_cargo_project(work: Path) -> None:
    """建一个最小 Rust 项目（控制台据此放行热更新 / 构建 / 维护面板）。"""
    (work / "src").mkdir(parents=True, exist_ok=True)
    (work / "Cargo.toml").write_text(
        '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\n',
        encoding="utf-8",
    )
    (work / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")


def make_workspace(work: Path) -> None:
    """建一个两成员 workspace（控制台据此发现多个可选目标）。"""
    (work / "Cargo.toml").write_text(
        '[workspace]\nresolver = "2"\nmembers = ["crates/app_a", "crates/app_b"]\n',
        encoding="utf-8",
    )
    for name in ("app_a", "app_b"):
        crate = work / "crates" / name
        (crate / "src").mkdir(parents=True, exist_ok=True)
        (crate / "Cargo.toml").write_text(
            f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n',
            encoding="utf-8",
        )
        (crate / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")


@dataclass
class Scenario:
    name: str
    keys: str
    check: Callable[[Path, str], None]
    setup: Callable[[Path], None] | None = None
    timeout: float = 20.0
    env: dict[str, str] | None = None


def check_home_paging(work: Path, sq: str) -> None:
    """首页选平台后下移到「退出控制台」：能找到该动作并正常退出。"""
    expect(sq, "目标平台", "Android", "桌面", "退出控制台")
    assert not (work / "rgpui.toml").exists()


def check_platform_switch(work: Path, sq: str) -> None:
    """平台选择：四个标签都在；→ 切到桌面，显示 dev serve 动作，副标题为本机 OS。"""
    expect(sq, "目标平台", "Android", "桌面", "Web", "TUI", "本机Windows", "devserve")
    assert "胖构建" in sq and "启动桌面应用" in sq, "桌面平台应显示 dev serve 动作说明"


def check_non_project_home(work: Path, sq: str) -> None:
    """非项目目录：首页标记「非项目目录」并给出引导，且四个平台都不摆出无效动作。"""
    expect(sq, "目标平台", "非项目目录", "未找到Cargo.toml", "新建项目", "环境检查", "配置")
    for invalid in ("热更新开发", "构建APK", "构建WASM", "构建TUI", "本地预览"):
        assert invalid not in sq, f"非项目目录不应显示无效动作：{invalid}"


def check_current_dir_shown(work: Path, sq: str) -> None:
    """首页项目卡显示当前目录完整路径（至少含盘符与场景临时目录名）。"""
    expect(sq, "当前项目", "rgpui-tui-smoke-current_dir-", "C:")
    # 完整路径应不止目录名：路径分隔符 / 盘符至少出现一个。
    assert ":\\" in sq or ":/" in sq, f"首页应显示完整路径而非仅目录名：{work}"


def check_web_platform(work: Path, sq: str) -> None:
    """平台选择：→ → 切到 Web，显示 trunk 构建 / 预览动作与 WASM 副标题。"""
    expect(sq, "目标平台", "浏览器/WASM", "构建WASM", "本地预览", "trunkbuild", "trunkserve")


def check_tui_platform(work: Path, sq: str) -> None:
    """平台选择：→ → → 切到 TUI，显示 cargo build 与示例列表动作。"""
    expect(sq, "目标平台", "TUI", "终端渲染", "终端示例列表", "rgpui-tui", "target/tui")


def check_perf_visible(work: Path, sq: str) -> None:
    """首页不显示控制台自己的指标（目标应用未连接），但保留 F2 切换提示与平台选择器。"""
    expect(sq, "目标平台", "F2指标")
    assert "目标 CPU" not in sq, "首页没有目标应用，不应显示指标"
    assert "绘制" not in sq, "首页不显示控制台自己的绘制耗时"


def check_perf_hidden(work: Path, sq: str) -> None:
    """RGPUI_TUI_PERF=0 时同样无指标：底栏没有绘制耗时，F2 提示与平台选择器仍在。"""
    expect(sq, "目标平台", "F2指标")
    assert "绘制" not in sq, "默认隐藏时不应出现绘制耗时指标"


def check_f2_toggle(work: Path, sq: str) -> None:
    """F2 切换：默认开 → 按一次关闭，底栏状态翻到「关」并给出可见反馈提示。"""
    expect(sq, "运行指标已关闭")


def check_target_screen(work: Path, sq: str) -> None:
    """workspace 首页发现「选择目标 crate」；进入后列出工作区根与两个 crate。"""
    expect(sq, "选择目标crate")
    expect(sq, "选择目标", "工作区根目录", "app_a", "app_b")


def check_target_switch(work: Path, sq: str) -> None:
    """选中 app_a 后切换工作目录，首页显示当前目标为 app_a，并恢复桌面热更新动作。"""
    expect(sq, "选择目标crate", "当前目标", "app_a")
    expect(sq, "热更新开发", "胖构建", "启动桌面应用")


def check_workspace_target_required(work: Path, sq: str) -> None:
    """多目标 workspace 未选具体 crate：首页不显示构建/热更新动作，给出先选目标的引导。"""
    expect(sq, "选择目标crate", "先选目标crate")
    for invalid in ("热更新开发", "构建APK", "工程维护", "构建WASM", "构建TUI", "本地预览"):
        assert invalid not in sq, f"未选目标时不应显示依赖具体 crate 的动作：{invalid}"


def check_scene_args_failure(work: Path, sq: str) -> None:
    """场景面板里清空默认参数、键入含空格与大写的参数并按 Enter 运行。"""
    expect(sq, "场景自检", "NoSuchToolXYZ", "启动场景工具失败", "失败", "重新运行")


def check_scene_help_scroll(work: Path, sq: str) -> None:
    """场景面板运行 `--help`，再用 `g` 到顶、`G` 回到底部。"""
    expect(sq, "场景自检", "用法:", "成功", "上翻", "G回到底部")
    hint = sq.rfind("上翻")
    last_line = sq.rfind("--sceneform--treeout.json")
    assert hint >= 0 and last_line > hint, (
        f"G 应把日志滚回底部（上翻提示 {hint}，末行 {last_line}）"
    )


def check_config_screen(work: Path, sq: str) -> None:
    """配置屏 `i` 生成默认 rgpui.toml；再次 `i` 拒绝覆盖。"""
    cfg = work / "rgpui.toml"
    assert cfg.is_file(), "i 应在当前目录生成 rgpui.toml"
    assert "rgpui" in cfg.read_text(encoding="utf-8")
    expect(sq, "配置", "已生成rgpui.toml", "拒绝覆盖", "已读取rgpui.toml")


def check_config_refuse(work: Path, sq: str) -> None:
    """r 重读后 q 返回首页，首页配置说明同步为已加载 rgpui.toml。"""
    cfg = work / "rgpui.toml"
    assert cfg.is_file()
    before = cfg.read_text(encoding="utf-8")
    expect(sq, "已生成rgpui.toml", "拒绝覆盖")
    assert cfg.read_text(encoding="utf-8") == before, "再次 i 不应改写已有文件"


def check_android_tools(work: Path, sq: str) -> None:
    """维护面板：sync 失败 → 选中 init 成功 → r 重跑 init 失败（目录已存在）。"""
    android = work / "android"
    assert (android / "app" / "build.gradle.kts").is_file(), "init 应生成 android/ 工程"
    assert (android / "app" / "src" / "main" / "AndroidManifest.xml").is_file()
    assert (android / "app" / "src" / "main" / "java" / "launcher" / "rgpui" / "RgpuiInputActivity.java").is_file()
    expect(
        sq,
        "Android工程维护",
        "android/目录不存在",
        "Android目标已初始化",
        "android/目录已存在",
        "失败",
    )


def check_new_project(work: Path, sq: str) -> None:
    """新建项目向导键入名称 → 后台生成骨架 → 返回首页提示 cd。"""
    app = work / "smoke-app"
    for rel in (
        "Cargo.toml",
        "src/main.rs",
        "rgpui.toml",
        "android/app/build.gradle.kts",
    ):
        assert (app / rel).is_file(), f"新建项目应生成 {rel}"
    expect(sq, "新建项目", "smoke-app", "已创建项目smoke-app")


def check_new_project_in_workspace(work: Path, sq: str) -> None:
    """workspace 根新建项目：自动登记到 members，且成员清单不声明独立 [workspace]。"""
    app = work / "ws-app"
    assert (app / "Cargo.toml").is_file(), "应生成项目清单"
    member_manifest = (app / "Cargo.toml").read_text(encoding="utf-8")
    assert "[workspace]" not in member_manifest, "workspace 成员不应声明独立 [workspace]"
    root_manifest = (work / "Cargo.toml").read_text(encoding="utf-8")
    assert '"ws-app"' in root_manifest, f"根 Cargo.toml 的 members 应含 ws-app：{root_manifest}"
    expect(sq, "新建项目", "已登记到workspace", "ws-app")


def check_new_project_web(work: Path, sq: str) -> None:
    """Web 平台新建项目：生成 trunk 入口与 Rust 工程，不生成 android/。"""
    app = work / "web-app"
    for rel in ("Cargo.toml", "src/main.rs", "rgpui.toml", "index.html", "trunk.toml"):
        assert (app / rel).is_file(), f"Web 新建项目应生成 {rel}"
    assert not (app / "android").exists(), "Web 平台不应生成 android/ 工程骨架"
    expect(sq, "Web平台", "web-app", "已创建项目web-app")


def check_new_project_desktop(work: Path, sq: str) -> None:
    """桌面平台新建项目：只有 Rust 工程，不生成 android/ 与 web 入口。"""
    app = work / "desk-app"
    for rel in ("Cargo.toml", "src/main.rs", "rgpui.toml"):
        assert (app / rel).is_file(), f"桌面新建项目应生成 {rel}"
    assert not (app / "android").exists(), "桌面平台不应生成 android/ 工程骨架"
    assert not (app / "index.html").exists(), "桌面平台不应生成 web 入口"
    expect(sq, "桌面平台", "desk-app", "已创建项目desk-app")


def check_android_env(work: Path, sq: str) -> None:
    """Android 环境面板：只跑 Android 专项检查，提供 c 快捷配置 SDK。"""
    expect(sq, "Android环境", "快捷配置SDK", "重新检查")
    assert "SDK" in sq, "应展示 Android SDK 检查项"
    assert "设备连接" in sq, "应展示设备 / 模拟器连接检查项"
    # 按 c 后必有反馈（已设置 / 已自动设置 / 未找到），不依赖具体环境。
    assert "ANDROID_HOME" in sq or "ANDROIDHOME" in sq, "快捷配置应给出 ANDROID_HOME 反馈"


def check_doctor(work: Path, sq: str) -> None:
    """doctor 面板后台检查并逐项展示结果（✓ 通过 / ✗ 未通过 + 修复建议）。"""
    expect(sq, "环境检查", "重新检查")
    # 面板复用 doctor 内核逐项输出，没有「N/N」汇总行；检查项以 ✓/✗ 标记、
    # 并按平台分组（android / windows / linux / macos），这些是稳定特征。
    assert "✓" in sq or "✗" in sq, "doctor 应展示检查项结果（✓/✗）"
    assert "android" in sq.lower(), "doctor 应按平台分组展示检查项"


def check_android_dev_failure(work: Path, sq: str) -> None:
    """Android 热更新面板：空项目构建失败后停在失败态，底栏呈现 q 返回 / x 退出 / shift+r 重启。"""
    expect(sq, "Android热更新", "预检", "失败", "会话已结束：按q返回首页后重新进入")
    # 底栏按键语义：q 返回保留会话、x 退出、shift+r 重启（两段确认）。
    expect(sq, "x退出", "shift+r")


def check_dev_mouse_selection(work: Path, sq: str) -> None:
    """dev 面板鼠标点击日志行后按 c 能复制：验证窗口坐标 → 字符格列映射。"""
    expect(sq, "Android热更新")
    assert "已复制" in sq, "点击日志后 c 应复制并提示已复制"
    assert "未选中日志" not in sq, "点击日志行不应提示未选中"


def check_home_project_selection(work: Path, sq: str) -> None:
    """首页当前项目路径可字符级拖选并复制：拖动后按 c 复制并给路径 toast。"""
    expect(sq, "当前项目", "已复制当前项目路径")
    assert "未选中内容" not in sq, "拖选项目路径后不应提示未选中"


def check_scene_mouse_drag(work: Path, sq: str) -> None:
    """场景自检面板日志可拖选复制：拖动 CJK 日志后按 c 提示复制 1 行。"""
    expect(sq, "场景自检", "已复制1行到剪贴板")
    assert "未选中" not in sq, "拖选日志后不应提示未选中"


def check_dev_context_menu(work: Path, sq: str) -> None:
    """dev 面板按 m 弹右键菜单：菜单不透明盖住下层日志，四项文案完整可读。

    早期文本模式下菜单只有底色、没有字形遮挡，下层日志文字会从菜单里透出来把
    菜单项打断；现在上层不透明 Quad 会屏蔽先绘制（order 更小）的字形，四项都完整。
    """
    expect(sq, "日志操作", "复制所选", "复制此行", "全选日志", "复制全部")
    # 选中「复制此行」并执行后，右上角出现 toast（已复制本行 / 该行为空）。
    assert "已复制" in sq or "无可复制" in sq, "执行菜单动作后应有复制结果 toast"


SCENARIOS: list[Scenario] = [
    Scenario(
        name="home_paging_and_exit",
        keys="down " * 9 + "enter",
        check=check_home_paging,
    ),
    Scenario(
        name="platform_switch",
        setup=make_cargo_project,
        keys="wait:400 right wait:600 q wait:150 q",
        check=check_platform_switch,
    ),
    Scenario(
        name="web_platform",
        setup=make_cargo_project,
        keys="wait:400 right right wait:600 q wait:150 q",
        check=check_web_platform,
    ),
    Scenario(
        name="tui_platform",
        setup=make_cargo_project,
        keys="wait:400 right right right wait:600 q wait:150 q",
        check=check_tui_platform,
    ),
    Scenario(
        name="non_project_home",
        keys="wait:400 right right right wait:600 q wait:150 q",
        check=check_non_project_home,
    ),
    Scenario(
        name="current_dir",
        keys="wait:400 q",
        check=check_current_dir_shown,
    ),
    Scenario(
        name="f2_toggle",
        keys="wait:400 f2 wait:300 q",
        check=check_f2_toggle,
    ),
    Scenario(
        name="perf_visible",
        keys="wait:400 q",
        check=check_perf_visible,
    ),
    Scenario(
        name="perf_hidden",
        keys="wait:400 q",
        check=check_perf_hidden,
        env={"RGPUI_TUI_PERF": "0"},
    ),
    Scenario(
        name="scene_args_failure",
        setup=make_cargo_project,
        keys=(
            "down down down down enter wait:150 "
            + "backspace " * 6
            + "type:--exe space type:NoSuchToolXYZ enter wait:900 q wait:150 q"
        ),
        check=check_scene_args_failure,
    ),
    Scenario(
        name="scene_help_scroll",
        setup=make_cargo_project,
        keys=(
            "down down down down enter wait:150 "
            + "backspace " * 6
            + "type:--help enter wait:800 g wait:200 G wait:200 q wait:150 q"
        ),
        check=check_scene_help_scroll,
    ),
    Scenario(
        name="config_init",
        keys="down " * 2 + "enter wait:200 i wait:300 i wait:300 q wait:150 q",
        check=check_config_screen,
    ),
    Scenario(
        name="config_refuse",
        keys="down " * 2 + "enter wait:200 i wait:300 i wait:300 r wait:200 q wait:150 q",
        check=check_config_refuse,
    ),
    Scenario(
        name="android_tools",
        setup=make_cargo_project,
        keys=(
            "down down enter wait:200 enter wait:700 down enter wait:1800 "
            "r wait:700 q wait:150 q"
        ),
        check=check_android_tools,
    ),
    Scenario(
        name="new_project",
        keys=(
            "down " * 3
            + "enter wait:150 type:smoke-app wait:100 enter wait:2000 q wait:150 q"
        ),
        check=check_new_project,
    ),
    Scenario(
        name="new_project_in_workspace",
        setup=make_workspace,
        keys="wait:300 down down down down down enter wait:150 type:ws-app wait:100 enter wait:2000 q wait:150 q",
        check=check_new_project_in_workspace,
    ),
    Scenario(
        name="new_project_web",
        setup=make_cargo_project,
        keys=(
            "right right wait:200 "
            + "down " * 5
            + "enter wait:150 type:web-app wait:100 enter wait:2000 q wait:150 q"
        ),
        check=check_new_project_web,
    ),
    Scenario(
        name="new_project_desktop",
        setup=make_cargo_project,
        keys=(
            "right wait:200 "
            + "down " * 5
            + "enter wait:150 type:desk-app wait:100 enter wait:2000 q wait:150 q"
        ),
        check=check_new_project_desktop,
    ),
    Scenario(
        name="workspace_target_required",
        setup=make_workspace,
        keys="wait:400 q wait:150 q",
        check=check_workspace_target_required,
    ),
    Scenario(
        name="target_screen",
        setup=make_workspace,
        keys="wait:400 right wait:200 enter wait:600 q wait:150 q",
        check=check_target_screen,
    ),
    Scenario(
        name="target_switch",
        setup=make_workspace,
        keys="wait:400 right wait:200 enter wait:400 down enter wait:600 q wait:150 q",
        check=check_target_switch,
    ),
    Scenario(
        name="android_env",
        setup=make_cargo_project,
        keys="down down down enter wait:1500 c wait:200 q wait:150 q",
        check=check_android_env,
        timeout=20.0,
    ),
    Scenario(
        name="doctor",
        keys="down " * 1 + "enter wait:7000 q wait:150 q",
        check=check_doctor,
        timeout=25.0,
    ),
    Scenario(
        name="android_dev_failure",
        setup=make_cargo_project,
        keys="enter wait:3500 R wait:300 q wait:200 q",
        check=check_android_dev_failure,
        timeout=25.0,
    ),
    Scenario(
        name="dev_mouse_selection",
        setup=make_cargo_project,
        # 进入 dev 面板 → 点第一行日志（窗口坐标 60,34）→ c 复制 → 返回退出。
        keys="enter wait:3500 click:60,34 wait:200 c wait:300 q wait:200 q",
        check=check_dev_mouse_selection,
        timeout=25.0,
    ),
    Scenario(
        name="dev_context_menu",
        setup=make_cargo_project,
        # 进入 dev 面板 → m 弹菜单 → down 选「复制此行」→ enter 执行 → toast。
        keys="enter wait:3500 m wait:300 down wait:150 enter wait:300 q wait:200 q",
        check=check_dev_context_menu,
        timeout=25.0,
    ),
    Scenario(
        name="home_project_selection",
        # 首页当前项目路径（第 4 个字符行）拖选前几格 → c 复制 → toast → q 退出。
        keys="wait:500 drag:40,70,90,70 wait:200 c wait:300 q",
        check=check_home_project_selection,
    ),
    Scenario(
        name="scene_mouse_drag",
        setup=make_cargo_project,
        # 场景自检 `--help` 日志第 3 行（y=150）拖选 CJK → c 复制 → q q 返回退出。
        keys="wait:1500 drag:50,150,90,150 wait:200 c wait:300 q wait:200 q",
        check=check_scene_mouse_drag,
        env={"RGPUI_TUI_AUTO_SCENE": "--help"},
        timeout=20.0,
    ),
]


def build_binary(binary: Path) -> None:
    """离线构建 rgpui 二进制（仅检查目标 crate）。"""
    print("[build] cargo build --offline -q -p rgpui-cli --bin rgpui")
    result = subprocess.run(
        ["cargo", "build", "--offline", "-q", "-p", "rgpui-cli", "--bin", "rgpui"],
        cwd=ROOT,
    )
    if result.returncode != 0:
        raise SystemExit("构建 rgpui 失败")
    if not binary.is_file():
        raise SystemExit(f"未找到二进制：{binary}")


def run_scenario(binary: Path, scenario: Scenario) -> tuple[bool, str]:
    """在独立临时目录运行一个场景；返回 (是否通过, 失败说明)。"""
    with tempfile.TemporaryDirectory(prefix=f"rgpui-tui-smoke-{scenario.name}-") as tmp:
        work = Path(tmp)
        if scenario.setup is not None:
            scenario.setup(work)
        env = os.environ.copy()
        env.update(
            {
                "RGPUI_TUI_MODE": "text",
                "RGPUI_TUI_ALLOW_NON_TTY": "1",
                "RGPUI_TUI_AUTO_QUIT_MS": str(AUTO_QUIT_MS),
                "RGPUI_TUI_AUTO_KEYS": scenario.keys,
            }
        )
        if scenario.env:
            env.update(scenario.env)
        try:
            proc = subprocess.run(
                [str(binary), "tui"],
                cwd=work,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=scenario.timeout,
            )
        except subprocess.TimeoutExpired as exc:
            output = exc.output or b""
            return False, _dump_failure(scenario, output, f"未在 {scenario.timeout:g}s 内退出")
        output = proc.stdout or b""
        text = output.decode("utf-8", "replace")
        squashed = squash(text)
        if proc.returncode != 0:
            return False, _dump_failure(
                scenario, output, f"退出码 {proc.returncode}（预期 0）"
            )
        try:
            scenario.check(work, squashed)
        except AssertionError as error:
            return False, _dump_failure(scenario, output, str(error))
        return True, ""


def _dump_failure(scenario: Scenario, output: bytes, reason: str) -> str:
    """保存失败输出并生成简短的定位信息。"""
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    log_path = LOG_DIR / f"{scenario.name}.log"
    log_path.write_bytes(output)
    plain = strip_ansi(output.decode("utf-8", "replace")).replace("\x00", "")
    tail = plain[-400:].replace("\n", " ")
    return f"{reason}（完整输出：{log_path}）\n    末尾：{tail}"


def main() -> int:
    parser = argparse.ArgumentParser(description="rgpui 交互控制台端到端冒烟")
    parser.add_argument("--no-build", action="store_true", help="跳过 cargo build，直接用现有二进制")
    parser.add_argument("--bin", type=Path, default=DEFAULT_BIN, help=f"rgpui 二进制路径（默认 {DEFAULT_BIN}）")
    parser.add_argument(
        "-s", "--scenario", action="append", default=[], help="只跑指定场景（可重复）"
    )
    parser.add_argument("-l", "--list", action="store_true", help="列出全部场景后退出")
    args = parser.parse_args()

    if args.list:
        for scenario in SCENARIOS:
            print(scenario.name)
        return 0

    selected = SCENARIOS
    if args.scenario:
        names = {scenario.name for scenario in SCENARIOS}
        unknown = [name for name in args.scenario if name not in names]
        if unknown:
            print(f"未知场景：{', '.join(unknown)}；可用 --list 查看", file=sys.stderr)
            return 2
        selected = [s for s in SCENARIOS if s.name in set(args.scenario)]

    binary = args.bin if args.bin.is_absolute() else ROOT / args.bin
    if not args.no_build:
        build_binary(binary)
    elif not binary.is_file():
        print(f"找不到二进制：{binary}（去掉 --no-build 先构建）", file=sys.stderr)
        return 2

    failed = 0
    for scenario in selected:
        ok, message = run_scenario(binary, scenario)
        if ok:
            print(f"[PASS] {scenario.name}")
        else:
            failed += 1
            print(f"[FAIL] {scenario.name}: {message}")
    print(f"\n{len(selected) - failed}/{len(selected)} 个场景通过")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
