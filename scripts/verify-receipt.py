#!/usr/bin/env python3
"""verify-receipt —— 本地门禁的「验证收据」。

把「我跑过哪些检查、结果如何、当时是什么工具链/提交/锁文件」固化成
receipt.json，并提供两个关键保证：

1. 对比 base 收据时，任何 base 里 verified 的检查在 head 里变成
   failed / degraded / skipped 都算回归，直接失败（degraded 不算通过）；
2. 收据自身也诚实：有 failed 或 degraded 时 gate_pass 就是 false，
   不能因为「命令退出码是 0」就冒充验证通过。

与 agent-audit.py 的分工：那个脚本不编译、只扫 diff 里的偷懒写法；
这里只负责「真实跑门禁 + 记账 + 回归对比」，不重复它的启发式规则。

用法：
    python scripts/verify-receipt.py emit                     # 快检并写 receipt.json
    python scripts/verify-receipt.py emit --profile full      # 含 clippy + 核心测试
    python scripts/verify-receipt.py emit --base old.json     # 产出并与 base 对比
    python scripts/verify-receipt.py emit --skip wasm:无 wasm 目标
    python scripts/verify-receipt.py emit --waiver fmt:等待上游 rustfmt 修复
    python scripts/verify-receipt.py compare --base a.json --head b.json
    python scripts/verify-receipt.py check --receipt receipt.json --strict
    python scripts/verify-receipt.py selftest                 # 纯逻辑自测，不跑 cargo

退出码：0 通过 / 1 检查或回归失败 / 2 用法或环境错误。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone

# Windows 控制台默认 GB2312，中文输出会直接抛 UnicodeEncodeError。
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001 - 老版本 Python 没有 reconfigure
    pass

RECEIPT_SCHEMA = 1
DEFAULT_OUT = "receipt.json"
DEFAULT_WAIVERS = "scripts/receipt-waivers.json"

# 状态语义（严格区分，degraded 绝不并入 verified）：
#   verified —— 命令退出 0 且没有降级信号
#   failed   —— 命令非零退出，或解析出 error
#   degraded —— 退出 0 但覆盖不全（有 warning / 部分平台 / 人工标记）
#   skipped  —— 显式跳过，必须写理由
STATUSES = ("verified", "failed", "degraded", "skipped")
FAILING = ("failed", "degraded")

# 门禁定义。profile=quick 的是秒级、每次提交都能跑的；full 另加 clippy 与核心单测。
# 与 CI hygiene job 的 cargo fmt 口径完全一致：逐 crate 跑，跳过 rgpui-linux
# （它的 Rust 2024 edition 语法 stable rustfmt 解析会失败）。`cargo fmt --all`
# 在本机可能通过，但在 CI 的 stable 工具链下会挂，故统一用这份清单。
FMT_CRATES = (
    "rgpui", "rgpui-3d", "rgpui-android", "rgpui-character", "rgpui-cli", "rgpui-dom",
    "rgpui-ios", "rgpui-macros", "rgpui-markdown", "rgpui-platform", "rgpui-term",
    "rgpui-tooling", "rgpui-web", "rgpui-wgpu", "rgpui-windows", "showcase",
)

CHECKS = {
    "fmt": {
        "argv": ["cargo", "fmt", "--all", "--", "--check"],  # 仅作展示，实际走 per_crate
        "profiles": ("quick", "full"),
        "timeout": 300,
        "per_crate": FMT_CRATES,
    },
    "agent-audit": {
        "argv": [sys.executable, "scripts/agent-audit.py", "--json"],
        "profiles": ("quick", "full"),
        "timeout": 300,
        "json_probe": True,  # warning > 0 记 degraded，error > 0 记 failed
    },
    "guards": {
        "argv": ["cargo", "test", "-p", "rgpui", "--test", "guards"],
        "profiles": ("quick", "full"),
        "timeout": 900,
    },
    "clippy": {
        "argv": ["cargo", "clippy", "--workspace", "--all-targets", "--offline",
                 "--", "-D", "warnings"],
        "profiles": ("full",),
        "timeout": 1800,
    },
    "test-core": {
        "argv": ["cargo", "test", "-p", "rgpui", "--lib"],
        "profiles": ("full",),
        "timeout": 1800,
    },
    "test-windows": {
        "argv": ["cargo", "test", "-p", "rgpui-windows", "--lib"],
        "profiles": ("full",),
        "timeout": 1800,
    },
    "test-markdown": {
        "argv": ["cargo", "test", "-p", "rgpui-markdown", "--lib"],
        "profiles": ("full",),
        "timeout": 1800,
    },
}

# 退出 0 但输出里出现这些，说明实际没验全，只能记 degraded。
DEGRADE_PATTERN = re.compile(
    r"test result: FAILED|FAILED tests?|warning: .*generated|SKIPPED due to", re.IGNORECASE
)


def run(argv: list[str], timeout: int | None = None) -> tuple[int, str, bool]:
    """执行命令，返回 (exit_code, 合并输出, 是否超时)。工具缺失返回 (127, 原因, False)。"""
    try:
        proc = subprocess.run(
            argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, encoding="utf-8", errors="replace", timeout=timeout,
        )
        return proc.returncode, proc.stdout, False
    except FileNotFoundError:
        return 127, f"工具不存在：{argv[0]}", False
    except subprocess.TimeoutExpired as exc:
        output = exc.stdout or ""
        if isinstance(output, bytes):
            output = output.decode("utf-8", errors="replace")
        return 124, f"{output}\n[超时 {timeout}s]", True


def git(*args: str) -> str | None:
    """只读 git 查询；失败返回 None，不打断收据产出。"""
    proc = subprocess.run(
        ["git", *args], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        text=True, encoding="utf-8", errors="replace",
    )
    return proc.stdout.strip() if proc.returncode == 0 else None


def collect_meta() -> dict:
    """收集 git / 工具链 / 锁文件指纹。"""
    head = git("rev-parse", "HEAD") or None
    branch = git("rev-parse", "--abbrev-ref", "HEAD")
    dirty_proc = subprocess.run(
        ["git", "status", "--porcelain"], stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True, encoding="utf-8", errors="replace",
    )
    dirty = dirty_proc.returncode == 0 and bool(dirty_proc.stdout.strip())

    _, rustc, _ = run(["rustc", "--version", "--verbose"])
    _, cargo, _ = run(["cargo", "--version"])

    locks = []
    tracked = git("ls-files", "*Cargo.lock") or "Cargo.lock"
    for path in [p.strip() for p in tracked.splitlines() if p.strip()]:
        try:
            with open(path, "rb") as handle:
                data = handle.read()
        except OSError:
            continue
        locks.append({
            "path": path.replace("\\", "/"),
            "sha256": hashlib.sha256(data).hexdigest(),
            "bytes": len(data),
        })
    return {
        "generated_at": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "git": {"head": head, "branch": branch, "dirty": dirty},
        "toolchain": {"rustc": rustc.strip(), "cargo": cargo.strip()},
        "locks": locks,
    }


def strip_comments(text: str) -> str:
    """去掉 // 与 /* */ 注释，避免把注释里的 unsafe / asm! 计进去。"""
    out = []
    i = 0
    in_line = in_block = False
    while i < len(text):
        c = text[i]
        nxt = text[i + 1] if i + 1 < len(text) else ""
        if in_line:
            if c == "\n":
                in_line = False
                out.append(c)
            i += 1
            continue
        if in_block:
            if c == "*" and nxt == "/":
                in_block = False
                i += 2
                continue
            out.append("\n" if c == "\n" else " ")
            i += 1
            continue
        if c == "/" and nxt == "/":
            in_line = True
            i += 2
            continue
        if c == "/" and nxt == "*":
            in_block = True
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def collect_counts() -> dict:
    """统计生产代码里 unsafe / FFI / asm 的启发式计数（排除测试代码）。"""
    tracked = git("ls-files", "*.rs") or ""
    unsafe = ffi = asm = files = 0
    for path in [p.strip() for p in tracked.splitlines() if p.strip()]:
        norm = path.replace("\\", "/")
        if "/tests/" in norm or norm.endswith("/tests.rs") or "test-support" in norm:
            continue
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as handle:
                code = strip_comments(handle.read())
        except OSError:
            continue
        files += 1
        unsafe += len(re.findall(r"\bunsafe\b", code))
        ffi += len(re.findall(r'extern\s+"(?:C|system|cdecl|stdcall)"', code))
        asm += len(re.findall(r"\bglobal_asm!\s*|\basm!\s*", code))
    return {
        "files_scanned": files,
        "unsafe": unsafe,
        "ffi": ffi,
        "asm": asm,
        "note": "启发式计数：仅排除注释与测试文件；增长需人工确认 SAFETY 注释是否补齐",
    }


def load_json_list(path: str | None) -> list[dict]:
    """加载 waiver 列表（JSON 数组）；文件不存在或格式错返回空并提示。"""
    if not path:
        return []
    try:
        with open(path, "r", encoding="utf-8") as handle:
            data = json.load(handle)
    except FileNotFoundError:
        return []
    except (OSError, ValueError) as exc:
        sys.stderr.write(f"警告：无法读取 waiver 文件 {path}：{exc}\n")
        return []
    if not isinstance(data, list):
        sys.stderr.write(f"警告：waiver 文件 {path} 应为 JSON 数组，已忽略\n")
        return []
    return [item for item in data if isinstance(item, dict) and item.get("check")]


def waiver_reasons(waivers: list[dict]) -> dict[str, str]:
    result = {}
    for item in waivers:
        reason = str(item.get("reason", "")).strip()
        if reason:
            result[str(item["check"])] = reason
    return result


def parse_name_reason(raw: str) -> tuple[str, str]:
    """解析 `name:理由`；理由为空视为用法错误。"""
    name, sep, reason = raw.partition(":")
    name = name.strip()
    reason = reason.strip()
    if not name or not sep or not reason:
        raise ValueError(f"需要 `名称:理由` 形式，收到：{raw!r}")
    return name, reason


def check_fmt_per_crate(crates: tuple[str, ...], timeout: int | None
                        ) -> tuple[int, str, bool]:
    """逐 crate 跑 fmt（跳过 rgpui-linux），与 CI 口径一致；任一失败即整体失败。"""
    failed = []
    for crate in crates:
        code, output, timed_out = run(["cargo", "fmt", "-p", crate, "--", "--check"], timeout)
        if timed_out or code != 0:
            failed.append(f"{crate}: {output.strip()[-500:]}")
    if failed:
        return 1, "\n".join(failed), False
    return 0, f"{len(crates)} 个 crate 格式检查通过（跳过 rgpui-linux）", False


def run_check(name: str, spec: dict) -> dict:
    """跑单个门禁，返回带 status 的结果条目。"""
    started = time.monotonic()
    if spec.get("per_crate"):
        code, output, timed_out = check_fmt_per_crate(spec["per_crate"], spec.get("timeout"))
    else:
        code, output, timed_out = run(spec["argv"], spec.get("timeout"))
    elapsed = round((time.monotonic() - started) * 1000)
    entry = {
        "status": "verified",
        "command": " ".join(spec["argv"]),
        "exit_code": code,
        "duration_ms": elapsed,
        "detail": output[-4000:].strip(),
    }

    # agent-audit 的 --json 输出：error 非零退出已经处理，warn 记 degraded。
    if spec.get("json_probe") and code == 0:
        try:
            payload = json.loads(output)
            warns = int(payload.get("warnings", 0))
            errors = int(payload.get("errors", 0))
            scanned = payload.get("files", "?")
            entry["detail"] = f"扫描 {scanned} 文件：error {errors} / warn {warns}"
            if warns:
                entry.update(status="degraded")
        except (ValueError, TypeError):
            entry.update(status="degraded", detail="agent-audit JSON 输出无法解析")

    if code != 0:
        reason = "超时" if timed_out else f"退出码 {code}"
        entry.update(status="failed", detail=f"{reason}：{output[-2000:].strip()}")
    elif entry["status"] == "verified" and DEGRADE_PATTERN.search(output):
        entry.update(status="degraded", detail="输出含降级/失败信号，见 detail")
    return entry


def gate_pass(receipt: dict) -> bool:
    """收据自身是否算通过：任何 failed/degraded 都不通过，skipped 必须带理由。"""
    waived = waiver_reasons(receipt.get("waivers", []))
    for name, entry in receipt.get("checks", {}).items():
        status = entry.get("status")
        if status in FAILING and name not in waived:
            return False
        if status == "skipped" and not (entry.get("reason") or name in waived):
            return False
    return bool(receipt.get("checks"))


def compare_receipts(base: dict, head: dict) -> dict:
    """对比 base/head：base 里 verified 的检查在 head 里变差即回归。"""
    regressions = []
    improved = []
    base_checks = base.get("checks", {})
    head_checks = head.get("checks", {})
    head_waived = waiver_reasons(head.get("waivers", []))
    base_waived = waiver_reasons(base.get("waivers", []))

    for name, before in base_checks.items():
        old = before.get("status")
        after = head_checks.get(name)
        if after is None:
            regressions.append({"check": name, "why": "检查在 head 消失"})
            continue
        new = after.get("status")
        if new not in STATUSES:
            regressions.append({"check": name, "why": f"未知状态 {new!r}"})
            continue
        if old == "verified" and new in FAILING + ("skipped",):
            # waiver 只能豁免「已知且写了理由」的降级，且 base 不能已经在豁免。
            if name in head_waived and name not in base_waived:
                improved.append({"check": name, "why": f"waiver：{head_waived[name]}"})
            else:
                regressions.append({
                    "check": name,
                    "why": f"回归 verified → {new}（degraded/skipped 不算通过）",
                })
        elif old in FAILING + ("skipped",) and new == "verified":
            improved.append({"check": name, "why": f"{old} → verified"})

    if base.get("gate_pass") and not head.get("gate_pass"):
        regressions.append({"check": "*", "why": "整体门禁从通过变为不通过"})

    base_counts = base.get("counts", {})
    head_counts = head.get("counts", {})
    count_delta = {
        key: head_counts.get(key, 0) - base_counts.get(key, 0)
        for key in ("unsafe", "ffi", "asm")
        if isinstance(head_counts.get(key), int) and isinstance(base_counts.get(key), int)
    }
    return {"regressions": regressions, "improved": improved, "count_delta": count_delta}


def print_receipt(receipt: dict, result: dict | None) -> None:
    summary = receipt.get("summary", {})
    meta = receipt.get("meta", {})
    print(f"git {meta.get('git', {}).get('head') or '-'} "
          f"[{meta.get('git', {}).get('branch') or '-'}] "
          f"脏工作区={meta.get('git', {}).get('dirty')}")
    print(f"rustc: {meta.get('toolchain', {}).get('rustc', '-')}")
    for lock in meta.get("locks", []):
        print(f"lock {lock['path']}: sha256={lock['sha256'][:16]}… ({lock['bytes']} B)")
    counts = receipt.get("counts", {})
    print(f"计数：unsafe={counts.get('unsafe', '-')} ffi={counts.get('ffi', '-')} "
          f"asm={counts.get('asm', '-')}（扫描 {counts.get('files_scanned', '-')} 文件）")
    for name, entry in receipt.get("checks", {}).items():
        print(f"  [{entry.get('status'):>8}] {name:<14} {entry.get('detail', '')[:100]}")
    waived = waiver_reasons(receipt.get("waivers", []))
    for name, reason in waived.items():
        print(f"  [  waiver] {name:<14} {reason}")
    print(f"汇总：verified={summary.get('verified', 0)} failed={summary.get('failed', 0)} "
          f"degraded={summary.get('degraded', 0)} skipped={summary.get('skipped', 0)} "
          f"→ gate_pass={receipt.get('gate_pass')}")
    if result is not None:
        for item in result.get("regressions", []):
            print(f"  回归 {item['check']}: {item['why']}")
        for item in result.get("improved", []):
            print(f"  改善 {item['check']}: {item['why']}")
        delta = result.get("count_delta", {})
        if delta:
            print(f"  计数变化：{delta}")


def cmd_emit(args: argparse.Namespace) -> int:
    if args.profile not in ("quick", "full"):
        sys.stderr.write("错误：--profile 只能是 quick 或 full\n")
        return 2

    waivers = load_json_list(args.waivers)
    for raw in args.waiver:
        try:
            name, reason = parse_name_reason(raw)
        except ValueError as exc:
            sys.stderr.write(f"错误：{exc}\n")
            return 2
        waivers.append({"check": name, "reason": reason})
    skipped = {}
    for raw in args.skip:
        try:
            name, reason = parse_name_reason(raw)
        except ValueError as exc:
            sys.stderr.write(f"错误：{exc}\n")
            return 2
        skipped[name] = reason

    checks = {}
    for name, spec in CHECKS.items():
        if args.profile not in spec["profiles"]:
            continue
        if name in skipped:
            checks[name] = {"status": "skipped", "reason": skipped[name],
                            "command": " ".join(spec["argv"]), "detail": skipped[name]}
            continue
        checks[name] = run_check(name, spec)
        if args.verbose:
            sys.stderr.write(f"[{checks[name]['status']}] {name}\n")

    summary = {status: sum(1 for c in checks.values() if c["status"] == status)
               for status in STATUSES}
    receipt = {
        "schema": RECEIPT_SCHEMA,
        "meta": collect_meta(),
        "counts": collect_counts(),
        "checks": checks,
        "waivers": waivers,
        "summary": summary,
        "gate_pass": False,
    }
    receipt["gate_pass"] = gate_pass(receipt)

    result = None
    if args.base:
        try:
            with open(args.base, "r", encoding="utf-8") as handle:
                base = json.load(handle)
        except (OSError, ValueError) as exc:
            sys.stderr.write(f"错误：无法读取 base 收据 {args.base}：{exc}\n")
            return 2
        result = compare_receipts(base, receipt)

    with open(args.out, "w", encoding="utf-8") as handle:
        json.dump(receipt, handle, ensure_ascii=False, indent=2)
        handle.write("\n")
    print_receipt(receipt, result)
    print(f"收据已写入 {args.out}")

    if result and result["regressions"]:
        sys.stderr.write(f"发现 {len(result['regressions'])} 项回归，拒绝通过\n")
        return 1
    if args.strict and not receipt["gate_pass"]:
        sys.stderr.write("门禁未全部通过（--strict），拒绝通过\n")
        return 1
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    try:
        with open(args.base, "r", encoding="utf-8") as handle:
            base = json.load(handle)
        with open(args.head, "r", encoding="utf-8") as handle:
            head = json.load(handle)
    except (OSError, ValueError) as exc:
        sys.stderr.write(f"错误：无法读取收据：{exc}\n")
        return 2
    result = compare_receipts(base, head)
    print(f"base={base.get('meta', {}).get('git', {}).get('head') or '-'} "
          f"head={head.get('meta', {}).get('git', {}).get('head') or '-'}")
    for item in result["regressions"]:
        print(f"  回归 {item['check']}: {item['why']}")
    for item in result["improved"]:
        print(f"  改善 {item['check']}: {item['why']}")
    print(f"回归 {len(result['regressions'])} 项；计数变化 {result['count_delta']}")
    return 1 if result["regressions"] else 0


def cmd_check(args: argparse.Namespace) -> int:
    try:
        with open(args.receipt, "r", encoding="utf-8") as handle:
            receipt = json.load(handle)
    except (OSError, ValueError) as exc:
        sys.stderr.write(f"错误：无法读取收据：{exc}\n")
        return 2
    ok = (receipt.get("schema") == RECEIPT_SCHEMA
          and isinstance(receipt.get("checks"), dict))
    if args.strict:
        ok = ok and gate_pass(receipt)
    print(f"收据 schema={receipt.get('schema')} gate_pass={receipt.get('gate_pass')} "
          f"→ {'有效' if ok else '无效'}")
    return 0 if ok else 1


def fake_receipt(checks: dict, waivers: list[dict] | None = None,
                 gate: bool | None = None) -> dict:
    """构造只含必要字段的假收据，供自测使用。"""
    result = {"checks": checks, "waivers": waivers or []}
    result["gate_pass"] = gate_pass(result) if gate is None else gate
    return result


def cmd_selftest(_args: argparse.Namespace) -> int:
    failures = []

    def expect(cond: bool, label: str) -> None:
        if not cond:
            failures.append(label)

    ok = {"status": "verified"}
    bad = {"status": "failed"}
    deg = {"status": "degraded"}
    ski = {"status": "skipped", "reason": "无环境"}
    ski_bare = {"status": "skipped"}

    # gate_pass：failed / degraded 不冒充通过；无理由 skipped 也不通过。
    expect(gate_pass(fake_receipt({"a": ok})), "纯 verified 应通过")
    expect(not gate_pass(fake_receipt({"a": bad})), "failed 不应通过")
    expect(not gate_pass(fake_receipt({"a": deg})), "degraded 不应通过")
    expect(not gate_pass(fake_receipt({"a": ski_bare})), "无理由 skipped 不应通过")
    expect(gate_pass(fake_receipt({"a": ski}, waivers=[{"check": "a", "reason": "环境缺失"}])),
           "带 waiver 的 skipped 应通过")
    expect(not gate_pass(fake_receipt({})), "空收据不应通过")

    # 回归：base verified → head failed/degraded/skipped/消失，全部拦截。
    base = fake_receipt({"fmt": ok, "clippy": ok, "guards": ok})
    for new, label in ((bad, "failed"), (deg, "degraded"),
                       ({"status": "skipped", "reason": "跳过"}, "skipped")):
        head = fake_receipt({"fmt": ok, "clippy": new, "guards": ok})
        res = compare_receipts(base, head)
        expect(any(r["check"] == "clippy" for r in res["regressions"]),
               f"verified → {label} 应判回归")
    res = compare_receipts(base, fake_receipt({"fmt": ok, "guards": ok}))
    expect(any(r["check"] == "clippy" for r in res["regressions"]),
           "检查消失应判回归")

    # 新增 waiver 可豁免降级，但 base 已豁免的不能再靠它掩盖新回归。
    waived = fake_receipt({"fmt": ok, "clippy": deg, "guards": ok},
                          waivers=[{"check": "clippy", "reason": "等上游修复"}])
    expect(not compare_receipts(base, waived)["regressions"],
           "新 waiver 应豁免降级")
    base_waived = fake_receipt(base["checks"],
                               waivers=[{"check": "clippy", "reason": "历史豁免"}])
    expect(any(r["check"] == "clippy"
               for r in compare_receipts(base_waived, waived)["regressions"]),
           "base 已豁免时不得靠 waiver 掩盖回归")
    expect(not compare_receipts(base, fake_receipt({"fmt": ok, "clippy": ok,
                                                   "guards": ok}))["regressions"],
           "完全一致不应判回归")
    expect(any(i["check"] == "clippy" for i in compare_receipts(
        fake_receipt({"clippy": deg}), fake_receipt({"clippy": ok}))["improved"]),
        "degraded → verified 应记改善")

    # 注释清除不能把注释里的 unsafe / asm! 算进去。
    stripped = strip_comments('// unsafe { todo!() }\n/* asm!("x") */\nunsafe { asm!("") }')
    expect("todo" not in stripped and stripped.count("unsafe") == 1,
           "strip_comments 应去掉注释里的关键字")

    if failures:
        for label in failures:
            print(f"FAIL  {label}")
        print(f"自测失败 {len(failures)} 项")
        return 1
    print("自测通过：状态语义、回归拦截、waiver、注释清除均符合预期")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="本地门禁的验证收据与回归对比")
    sub = parser.add_subparsers(dest="command", required=True)

    emit = sub.add_parser("emit", help="跑门禁并写 receipt.json")
    emit.add_argument("--out", default=DEFAULT_OUT)
    emit.add_argument("--profile", default="quick", choices=("quick", "full"))
    emit.add_argument("--base", help="与已有收据对比，回归即失败")
    emit.add_argument("--waivers", default=DEFAULT_WAIVERS)
    emit.add_argument("--waiver", action="append", default=[], metavar="名称:理由",
                      help="临时豁免（需理由）")
    emit.add_argument("--skip", action="append", default=[], metavar="名称:理由",
                      help="跳过某检查（需理由）")
    emit.add_argument("--strict", action="store_true", help="门禁未全通过即失败")
    emit.add_argument("--verbose", action="store_true")
    emit.set_defaults(func=cmd_emit)

    compare = sub.add_parser("compare", help="对比两份收据")
    compare.add_argument("--base", required=True)
    compare.add_argument("--head", required=True)
    compare.set_defaults(func=cmd_compare)

    check = sub.add_parser("check", help="校验收据格式与（可选）通过状态")
    check.add_argument("--receipt", default=DEFAULT_OUT)
    check.add_argument("--strict", action="store_true")
    check.set_defaults(func=cmd_check)

    selftest = sub.add_parser("selftest", help="纯逻辑自测，不跑 cargo")
    selftest.set_defaults(func=cmd_selftest)
    return parser


def main() -> int:
    args = build_parser().parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
