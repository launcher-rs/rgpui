#!/usr/bin/env python3
"""project-health —— 工程体检：依赖卫生、构建耗时、target 膨胀。

三个子命令，按需手动跑，不进 CI（见 docs/TODO.md A6 落地说明）：

    deps     查 workspace 依赖的版本漂移 / 绕过 workspace 写死 / 未 pin 的 git 依赖，
             并用 `cargo metadata --offline --locked` 验证锁文件可离线解析。
    timings  聚合 `cargo build --timings` 生成的 cargo-timing-*.json，按 crate
             累加耗时排序，定位慢 crate。
    clean    只读报告 target 各构建目录占用；真正清理必须显式 --apply，
             且一律走 `cargo clean` 官方机制（不直接删目录）。

另有 `selftest`：不读真实仓库、不跑 cargo 的纯逻辑自测。

退出码：0 无 error / 1 体检发现 error（或 --strict 下有 finding）/ 2 用法或环境错误。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

# Windows 控制台默认 GB2312，中文输出会抛 UnicodeEncodeError。
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001 - 老版本 Python 没有 reconfigure
    pass

DEFAULT_ROOT = Path(__file__).resolve().parent.parent
DEP_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
# 这些目录不是 workspace 成员，扫描 manifest 时跳过。
SKIP_DIRS = {"target", "temp", ".git", ".workbuddy", "node_modules", "__pycache__"}


def human_size(nbytes: int) -> str:
    """字节数转人类可读（1024 进制）。"""
    size = float(nbytes)
    for unit in ("B", "KiB", "MiB", "GiB", "TiB"):
        if size < 1024.0 or unit == "TiB":
            return f"{size:.0f} B" if unit == "B" else f"{size:.1f} {unit}"
        size /= 1024.0
    return f"{size:.1f} TiB"  # pragma: no cover - 防御性兜底


def duration_str(seconds: float) -> str:
    if seconds < 1.0:
        return f"{seconds * 1000:.0f}ms"
    return f"{seconds:.2f}s"


def iter_manifests(root: Path) -> list[Path]:
    """收集根 manifest + workspace members 的 manifest（跳过构建/临时目录）。"""
    root_manifest = root / "Cargo.toml"
    if not root_manifest.is_file():
        raise FileNotFoundError(f"找不到根 Cargo.toml：{root_manifest}")
    out = [root_manifest]
    with root_manifest.open("rb") as fh:
        workspace = tomllib.load(fh).get("workspace", {})
    for member in workspace.get("members", []):
        member_dir = root / member
        if not member_dir.is_dir():
            continue
        manifest = member_dir / "Cargo.toml"
        if manifest.is_file():
            out.append(manifest)
    return out


def dep_specs(manifest: dict) -> list[tuple[str, str, str | dict]]:
    """从一个 manifest 字典里抽出 (name, table, spec) 三元组。"""
    found: list[tuple[str, str, str | dict]] = []
    tables = [(name, manifest.get(name, {})) for name in DEP_TABLES]
    for cfg, target_tbl in manifest.get("target", {}).items():
        if not isinstance(target_tbl, dict):
            continue
        for name in DEP_TABLES:
            tables.append((f"target.{cfg}.{name}", target_tbl.get(name, {})))
    for table, entries in tables:
        if not isinstance(entries, dict):
            continue
        for name, spec in entries.items():
            found.append((name, table, spec))
    return found


def spec_dict(spec: str | dict) -> dict:
    return {"version": spec} if isinstance(spec, str) else dict(spec)


def run_cargo(root: Path, argv: list[str], timeout: int = 120) -> tuple[int, str]:
    try:
        proc = subprocess.run(
            ["cargo", *argv],
            cwd=root,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return proc.returncode, (proc.stderr or proc.stdout).strip()
    except FileNotFoundError:
        return 2, "找不到 cargo 可执行文件"
    except subprocess.TimeoutExpired:
        return 2, f"cargo {' '.join(argv)} 超时（{timeout}s）"


# --------------------------------------------------------------------------
# deps
# --------------------------------------------------------------------------
def analyze_deps(root: Path) -> dict:
    manifests = iter_manifests(root)
    ws_specs: dict[str, dict] = {}
    declared: dict[str, list[tuple[str, str, dict]]] = {}
    workspace_manifest = manifests[0]
    with workspace_manifest.open("rb") as fh:
        ws = tomllib.load(fh).get("workspace", {}).get("dependencies", {})
    for name, spec in ws.items():
        ws_specs[name] = spec_dict(spec)

    for path in manifests:
        with path.open("rb") as fh:
            data = tomllib.load(fh)
        rel = path.relative_to(root).as_posix()
        for name, table, raw_spec in dep_specs(data):
            declared.setdefault(name, []).append((rel, table, spec_dict(raw_spec)))

    findings: list[dict] = []

    # 1) 未 pin 的 git 依赖：git 源必须带 rev/tag（branch 仍会漂移，不算 pin）。
    git_count = 0
    for name, spec in ws_specs.items():
        if "git" in spec:
            git_count += 1
            if not ({"rev", "tag"} & spec.keys()):
                findings.append({
                    "level": "error", "kind": "unpinned_git", "name": name,
                    "where": "workspace.dependencies",
                    "detail": "git 依赖未用 rev/tag 固定 commit，会随上游漂移",
                })
    for name, sites in declared.items():
        for rel, table, spec in sites:
            if "git" in spec:
                git_count += 1
                if not ({"rev", "tag"} & spec.keys()):
                    findings.append({
                        "level": "error", "kind": "unpinned_git", "name": name,
                        "where": f"{rel}:{table}",
                        "detail": "git 依赖未用 rev/tag 固定 commit，会随上游漂移",
                    })

    # 2) 绕过 workspace.dependencies 写死版本/来源（内部 crate 应统一走 workspace）。
    for name, sites in declared.items():
        if name not in ws_specs:
            continue
        for rel, table, spec in sites:
            direct_keys = {"version", "path", "git"} & spec.keys()
            if direct_keys and spec.get("workspace") is not True:
                findings.append({
                    "level": "warning", "kind": "bypass_workspace", "name": name,
                    "where": f"{rel}:{table}",
                    "detail": f"workspace 已统一声明 {name}，此处又写死 {sorted(direct_keys)}",
                })

    # 3) 版本漂移：同一 crate 在不同 manifest 出现多种显式版本约束。
    for name, sites in declared.items():
        versions = {s["version"] for _, _, s in sites if isinstance(s.get("version"), str)}
        if len(versions) > 1:
            findings.append({
                "level": "warning", "kind": "version_drift", "name": name,
                "where": ", ".join(sorted({rel for rel, _, s in sites
                                           if isinstance(s.get("version"), str)})),
                "detail": "同一依赖出现多种版本约束：" + " / ".join(sorted(versions)),
            })

    # 4) offline audit：锁文件必须存在且能离线、锁定地解析。
    lockfile = root / "Cargo.lock"
    if not lockfile.is_file():
        findings.append({
            "level": "error", "kind": "missing_lock", "name": "Cargo.lock",
            "where": str(lockfile), "detail": "根 Cargo.lock 缺失，离线构建不可复现",
        })
    else:
        code, output = run_cargo(root, ["metadata", "--offline", "--locked", "--no-deps",
                                        "--format-version", "1"])
        if code != 0:
            findings.append({
                "level": "error", "kind": "offline_resolve", "name": "cargo metadata",
                "where": "Cargo.lock",
                "detail": f"--offline --locked 解析失败：{output.splitlines()[0] if output else '无输出'}",
            })
        # 锁文件里 git 源应 pin 到 40 位 commit（#<sha>）。
        lock_text = lockfile.read_text(encoding="utf-8", errors="replace")
        unpinned = []
        for url in re.findall(r'^source = "git\+([^"]+)"$', lock_text, re.MULTILINE):
            if not re.search(r"#[0-9a-fA-F]{40}$", url):
                unpinned.append(url)
        if unpinned:
            findings.append({
                "level": "error", "kind": "unpinned_lock_git", "name": "Cargo.lock",
                "where": "Cargo.lock",
                "detail": f"{len(unpinned)} 个 git 源未 pin 到 commit：{unpinned[0]}",
            })

    errors = sum(1 for f in findings if f["level"] == "error")
    warnings = sum(1 for f in findings if f["level"] == "warning")
    return {
        "manifests": len(manifests),
        "workspace_deps": len(ws_specs),
        "declared_entries": sum(len(v) for v in declared.values()),
        "unique_crates": len(declared),
        "git_deps": git_count,
        "errors": errors,
        "warnings": warnings,
        "findings": findings,
    }


def cmd_deps(args: argparse.Namespace) -> int:
    result = analyze_deps(args.root)
    print(f"[deps] 扫描 {result['manifests']} 个 manifest，"
          f"{result['declared_entries']} 条依赖声明 / {result['unique_crates']} 个 crate，"
          f"workspace 级 {result['workspace_deps']} 条，git 依赖 {result['git_deps']} 条")
    for finding in result["findings"]:
        level = finding["level"].upper()
        print(f"  {level:7} [{finding['kind']}] {finding['name']} @ {finding['where']}")
        print(f"          {finding['detail']}")
    if result["errors"] == 0 and result["warnings"] == 0:
        print("  OK      依赖卫生检查通过；Cargo.lock 可离线锁定解析")
    else:
        print(f"  汇总：{result['errors']} error / {result['warnings']} warning")
    if args.json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    if args.strict and result["findings"]:
        return 1
    return 1 if result["errors"] else 0


# --------------------------------------------------------------------------
# timings
# --------------------------------------------------------------------------
def aggregate_timings(payload: dict) -> list[tuple[str, float, int]]:
    """把 cargo timing JSON 聚合为 [(name, total_seconds, count)]，按耗时降序。"""
    totals: dict[str, tuple[float, int]] = {}
    for entry in payload.get("timings", []):
        name = entry.get("name", "")
        duration = entry.get("duration", [0, 0])
        if not isinstance(duration, list) or len(duration) < 2:
            continue
        secs, nanos = duration[0], duration[1]
        if not isinstance(secs, (int, float)) or not isinstance(nanos, (int, float)):
            continue
        old_secs, old_count = totals.get(name, (0.0, 0))
        totals[name] = (old_secs + float(secs) + float(nanos) / 1e9, old_count + 1)
    return sorted(((name, s, c) for name, (s, c) in totals.items()),
                  key=lambda row: row[1], reverse=True)


def cmd_timings(args: argparse.Namespace) -> int:
    timing_dir = args.root / "target" / "cargo-timings"
    if not timing_dir.is_dir():
        print(f"[timings] 无 {timing_dir}；先跑 `cargo build --timings` 生成计时数据")
        return 2
    files = sorted(timing_dir.glob("cargo-timing-*.json"), key=lambda p: p.stat().st_mtime)
    if not files:
        print(f"[timings] {timing_dir} 下没有 cargo-timing-*.json；先跑 `cargo build --timings`")
        return 2
    latest = files[-1]
    try:
        with latest.open("rb") as fh:
            payload = json.load(fh)
    except (OSError, ValueError) as exc:
        print(f"[timings] 读取 {latest.name} 失败：{exc}")
        return 2
    rows = aggregate_timings(payload)
    total = sum(row[1] for row in rows)
    top = rows[:args.top]
    print(f"[timings] 最新：{latest.name}（{len(rows)} 个 crate，累计 {duration_str(total)}）")
    print(f"  {'#':>3}  {'crate':<36} {'耗时':>10} {'调用':>6} {'占比':>7}")
    for idx, (name, seconds, count) in enumerate(top, 1):
        pct = (seconds / total * 100.0) if total else 0.0
        print(f"  {idx:>3}  {name:<36} {duration_str(seconds):>10} {count:>6} {pct:>6.1f}%")
    if args.json:
        print(json.dumps({
            "file": latest.name,
            "total_seconds": round(total, 3),
            "crates": [{"name": n, "seconds": round(s, 3), "count": c} for n, s, c in rows],
        }, ensure_ascii=False, indent=2))
    return 0


# --------------------------------------------------------------------------
# clean
# --------------------------------------------------------------------------
def dir_size(path: Path) -> int:
    """轻量累加文件大小（不读文件内容，不跟随符号链接）。"""
    total = 0
    try:
        for entry in os.scandir(path):
            try:
                if entry.is_dir(follow_symlinks=False):
                    total += dir_size(Path(entry.path))
                elif entry.is_file(follow_symlinks=False):
                    total += entry.stat(follow_symlinks=False).st_size
            except OSError:
                continue
    except OSError:
        return 0
    return total


def cmd_clean(args: argparse.Namespace) -> int:
    target = args.root / "target"
    if not target.is_dir():
        print(f"[clean] {target} 不存在，无需清理")
        return 0
    entries = sorted(
        ((p.name, dir_size(p)) for p in target.iterdir() if p.is_dir()),
        key=lambda row: row[1], reverse=True,
    )
    total = sum(size for _, size in entries)
    print(f"[clean] target 占用 {human_size(total)}（{'将执行清理' if args.apply else 'dry-run，未删除任何东西'}）")
    for name, size in entries:
        print(f"  {human_size(size):>10}  {name}/")
    timing_dir = target / "cargo-timings"
    if timing_dir.is_dir():
        timing_files = sorted(timing_dir.glob("cargo-timing-*.json"), key=lambda p: p.stat().st_mtime)
        stale = timing_files[:-1]  # 保留最新一份供 timings 复用
        stale_bytes = sum(p.stat().st_size for p in stale)
        print(f"  计时数据：{len(timing_files)} 份，其中 {len(stale)} 份旧文件约 {human_size(stale_bytes)}")

    if not args.apply:
        print("  提示：--apply 清理旧计时数据；--apply --package <名> / --profile <名> / --all 走 cargo clean")
        return 0

    # 安全网：只清理 target 内、且只通过 cargo clean 或明确的计时 JSON 删除。
    if args.all:
        argv = ["clean"]
        label = "cargo clean（全部构建产物）"
    elif args.package:
        argv = ["clean", "-p", args.package]
        label = f"cargo clean -p {args.package}"
    elif args.profile:
        argv = ["clean", "--profile", args.profile]
        label = f"cargo clean --profile {args.profile}"
    else:
        removed = 0
        for path in (stale if timing_dir.is_dir() else []):
            try:
                path.unlink()
                removed += 1
            except OSError as exc:
                print(f"  删除 {path.name} 失败：{exc}")
                return 1
        print(f"  已删除 {removed} 份旧计时 JSON（保留最新一份）")
        return 0

    print(f"  执行：{label}")
    code, output = run_cargo(args.root, argv, timeout=300)
    if code != 0:
        print(f"  清理失败（退出 {code}）：{output}")
        return 1
    print("  清理完成")
    return 0


# --------------------------------------------------------------------------
# selftest
# --------------------------------------------------------------------------
def selftest() -> int:
    checked = 0

    def expect(cond: bool, msg: str) -> None:
        nonlocal checked
        checked += 1
        if not cond:
            raise AssertionError(msg)

    expect(human_size(0) == "0 B", "human_size(0)")
    expect(human_size(1536) == "1.5 KiB", "human_size(1536)")
    expect(human_size(5 * 1024 ** 3).startswith("5.0 GiB"), "human_size GiB")

    pinned = {"git": "https://x/y", "rev": "abc"}
    unpinned = {"git": "https://x/y", "branch": "main"}
    expect("rev" in pinned, "pinned 识别")
    expect(not ({"rev", "tag"} & unpinned.keys()), "branch 不算 pin")

    sample = {"timings": [
        {"name": "a", "duration": [1, 500_000_000]},
        {"name": "b", "duration": [0, 250_000_000]},
        {"name": "a", "duration": [0, 500_000_000]},
        {"name": "bad", "duration": "nonsense"},
    ]}
    rows = aggregate_timings(sample)
    expect(len(rows) == 2, "无效 duration 应跳过")
    expect(rows[0][0] == "a" and abs(rows[0][1] - 2.0) < 1e-6, "同名 crate 累加")
    expect(rows[0][2] == 2, "调用次数累加")
    expect(abs(sum(r[1] for r in rows) - 2.25) < 1e-6, "总耗时")

    expect(duration_str(0.5) == "500ms", "duration_str ms")
    expect(duration_str(1.25) == "1.25s", "duration_str s")

    print(f"selftest OK：{checked} 项断言通过（不读仓库、不跑 cargo）")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="工程体检：deps / timings / clean")
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT,
                        help=f"仓库根目录（默认 {DEFAULT_ROOT}）")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_deps = sub.add_parser("deps", help="依赖卫生检查")
    p_deps.add_argument("--json", action="store_true", help="额外输出 JSON 结果")
    p_deps.add_argument("--strict", action="store_true", help="有任何 finding 即退出 1")

    p_tim = sub.add_parser("timings", help="聚合构建耗时")
    p_tim.add_argument("--top", type=int, default=15, help="显示前 N 个慢 crate")
    p_tim.add_argument("--json", action="store_true", help="额外输出完整 JSON 结果")

    p_clean = sub.add_parser("clean", help="target 占用报告与清理")
    p_clean.add_argument("--apply", action="store_true", help="真正执行清理（默认只报告）")
    p_clean.add_argument("--package", help="只清理指定 crate（走 cargo clean -p）")
    p_clean.add_argument("--profile", help="只清理指定 profile（走 cargo clean --profile）")
    p_clean.add_argument("--all", action="store_true", help="清理全部构建产物（走 cargo clean）")

    sub.add_parser("selftest", help="纯逻辑自测")

    args = parser.parse_args()
    try:
        if args.cmd == "deps":
            return cmd_deps(args)
        if args.cmd == "timings":
            return cmd_timings(args)
        if args.cmd == "clean":
            return cmd_clean(args)
        if args.cmd == "selftest":
            return selftest()
    except (FileNotFoundError, tomllib.TOMLDecodeError) as exc:
        print(f"错误：{exc}", file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    sys.exit(main())
