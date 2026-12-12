#!/usr/bin/env python3
"""agent-audit —— 不编译、只看 diff 的 agent 反模式扫描。

补 clippy 看不见的那一类问题：敷衍的 `#[allow]`、宽 lint 组抑制、空话
`SAFETY` 注释、`let _ =` 静默丢错、async 里阻塞 / 跨 `.await` 持锁、
无界 channel、clone 洪泛、裸 bool 参数、调试残留。

用法：
    python scripts/agent-audit.py                  # 扫 HEAD → 工作区（含已暂存）
    python scripts/agent-audit.py --base origin/main
    python scripts/agent-audit.py --all             # 扫全部跟踪的 .rs / Cargo.toml
    python scripts/agent-audit.py --json            # 机器可读
    python scripts/agent-audit.py --deny warn       # warn 也当失败

退出码：0 干净 / 1 有 error 级发现 / 2 git 或用法错误。

规则只做「行级 + 包围函数级」的启发式判断，宁可少报也不猜太远：
确定性的部分交给 clippy 与编译器，这里只兜住「能过 clippy 但明显是偷懒」的写法。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys

# Windows 控制台默认 GB2312，中文输出会直接抛 UnicodeEncodeError。
try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:  # noqa: BLE001 - 老版本 Python 没有 reconfigure
    pass

SCAN_SUFFIXES = (".rs", "Cargo.toml")
DEFAULT_EXCLUDES = ("temp/", "target/")

FILLER_SAFETY = {
    "",
    "safe",
    "ok",
    "fine",
    "it is safe",
    "this is safe",
    "unsafe is fine",
    "todo",
    "no idea",
    "因为这里是安全的",
    "安全",
}

BROAD_SUPPRESSIONS = (
    "allow(warnings)",
    "allow(unused)",
    "allow(clippy::all)",
    "allow(clippy::pedantic)",
    "allow(clippy::restriction)",
    "allow(clippy::nursery)",
    "expect(warnings)",
    "expect(unused)",
)

# 返回 Result 的常见调用：`let _ = x.write(..)` 这类静默丢错要提示。
FALLIBLE_CALL = re.compile(
    r"\.(write|write_all|flush|send|try_send|recv|close|shutdown|sync_all|sync_data"
    r"|set_nonblocking|kill|wait|remove_file|rename|copy|create_dir_all)\s*\("
)
BLOCKING_CALL = re.compile(
    r"(std::thread::sleep|thread::sleep|\.block_on\(|std::fs::(read|write|read_to_string)"
    r"|File::open\(|File::create\()"
)
CLONE_CALL = re.compile(r"\.clone\(\)")


class Finding:
    __slots__ = ("path", "line", "rule", "severity", "message", "snippet")

    def __init__(self, path, line, rule, severity, message, snippet):
        self.path = path
        self.line = line
        self.rule = rule
        self.severity = severity
        self.message = message
        self.snippet = snippet

    def as_dict(self):
        return {
            "path": self.path,
            "line": self.line,
            "rule": self.rule,
            "severity": self.severity,
            "message": self.message,
            "snippet": self.snippet.strip(),
        }


def run_git(args):
    proc = subprocess.run(
        ["git", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        encoding="utf-8", errors="replace",
    )
    if proc.returncode != 0:
        sys.stderr.write(proc.stderr)
        raise SystemExit(2)
    return proc.stdout


def collect_added_lines(base: str | None, scan_all: bool) -> dict[str, set[int]]:
    """返回 {文件: 新增行号集合}；`scan_all` 时返回所有匹配文件的全行号。"""
    if scan_all:
        files = run_git(["ls-files"]).splitlines()
        result = {}
        for path in files:
            if not path.endswith(SCAN_SUFFIXES) or is_excluded(path):
                continue
            try:
                with open(path, "r", encoding="utf-8", errors="replace") as handle:
                    count = len(handle.read().splitlines())
            except OSError:
                continue
            result[path] = set(range(1, count + 1))
        return result

    diff_args = ["diff", "--unified=0", "--no-color", base or "HEAD", "--", "*.rs", "*Cargo.toml"]
    diff = run_git(diff_args)
    added: dict[str, set[int]] = {}
    current = None
    new_line = 0
    for raw in diff.splitlines():
        if raw.startswith("+++ b/"):
            current = raw[6:]
            continue
        if raw.startswith("+++ /dev/null"):
            current = None
            continue
        if raw.startswith("@@"):
            match = re.match(r"@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", raw)
            if match:
                new_line = int(match.group(1))
            continue
        if current is None:
            continue
        if raw.startswith("+"):
            added.setdefault(current, set()).add(new_line)
            new_line += 1
        elif raw.startswith("-"):
            continue
        else:
            new_line += 1

    # 未跟踪的新文件不在 diff 里，但 agent 恰恰最爱「新建一个文件」，
    # 漏掉它们等于放过整份新代码。
    for path in run_git(["ls-files", "--others", "--exclude-standard"]).splitlines():
        if not path.endswith(SCAN_SUFFIXES) or is_excluded(path):
            continue
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as handle:
                count = len(handle.read().splitlines())
        except OSError:
            continue
        added[path] = set(range(1, count + 1))

    return {path: lines for path, lines in added.items() if lines and not is_excluded(path)}


def is_excluded(path: str) -> bool:
    normalized = path.replace("\\", "/")
    return any(normalized.startswith(prefix) for prefix in DEFAULT_EXCLUDES)


def read_lines(path: str) -> list[str]:
    with open(path, "r", encoding="utf-8", errors="replace") as handle:
        return handle.read().splitlines()


def enclosing_fn(lines: list[str], line_no: int) -> tuple[int, int, bool] | None:
    """找到包含 line_no 的函数：(起始行, 结束行, 是否 async)，行号 0 基。"""
    index = min(line_no - 1, len(lines) - 1)
    start = None
    depth = 0
    for i in range(index, -1, -1):
        text = lines[i]
        depth += text.count("}") - text.count("{")
        if re.search(r"^\s*(pub(\([^)]*\))?\s+)?(async\s+)?(unsafe\s+)?fn\s+\w+", text):
            if depth <= 0:
                start = i
                break
    if start is None:
        return None
    is_async = bool(re.search(r"\basync\s+fn\b", lines[start]))
    if not is_async:
        # 也兼容 `async fn` 换行或带泛型的情况，向上多看一行。
        if start > 0 and "async" in lines[start - 1]:
            is_async = True
    depth = 0
    end = len(lines) - 1
    for i in range(start, len(lines)):
        depth += lines[i].count("{") - lines[i].count("}")
        if depth <= 0 and i > start:
            end = i
            break
    return start, end, is_async


def comment_reason(text: str) -> str:
    idx = text.find("//")
    if idx < 0:
        return ""
    return text[idx + 2 :].strip()


def check_allow(lines: list[str], line_no: int, path: str) -> list[Finding]:
    findings = []
    text = lines[line_no - 1]
    stripped = text.strip()
    if not (stripped.startswith("#[allow(") or stripped.startswith("#[expect(")
            or stripped.startswith("#![allow(")):
        return findings

    joined = stripped
    for extra in lines[line_no : line_no + 3]:
        if ")" in joined:
            break
        joined += extra.strip()

    for needle in BROAD_SUPPRESSIONS:
        if needle in joined.replace(" ", ""):
            findings.append(Finding(
                path, line_no, "broad-lint-suppression", "error",
                f"`{needle}` 抑制整组 lint，等于对该文件关掉一片检查；改成具体 lint 名",
                text,
            ))
            break

    # 理由可以写在同行尾部，也可以写在属性上方 3 行内。
    reason = comment_reason(text)
    if not reason:
        for offset in (1, 2, 3):
            if line_no - 1 - offset < 0:
                break
            candidate = lines[line_no - 1 - offset]
            if candidate.strip().startswith("#"):
                continue
            reason = comment_reason(candidate)
            if reason:
                break
    if len(reason) < 8:
        findings.append(Finding(
            path, line_no, "allow-without-reason", "warn",
            "`#[allow]` 没写具体理由；写清「为什么这条 lint 在这里不适用」，否则视为偷懒",
            text,
        ))
    return findings


def check_safety(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    match = re.search(r"//\s*SAFETY\s*:(.*)", text)
    if not match:
        return []
    detail = match.group(1).strip().rstrip("。.").lower()
    if detail in FILLER_SAFETY or len(detail) < 15:
        return [Finding(
            path, line_no, "safety-boilerplate", "error",
            "`// SAFETY:` 写成了空话；必须说明「为什么这里的调用前置条件成立」",
            text,
        )]
    return []


def check_silent_discard(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    if not re.search(r"let\s+_\s*=\s*", text):
        return []
    # `let _ = ...` 吞掉 Result 基本只有两种情况：显式忽略且有注释，或者偷懒。
    if "//" in text and len(comment_reason(text)) >= 8:
        return []
    if FALLIBLE_CALL.search(text) or "Result" in text:
        return [Finding(
            path, line_no, "silent-error-discard", "warn",
            "`let _ =` 吞掉了可能失败的返回值；要么处理错误，要么写注释说明为什么可以忽略",
            text,
        )]
    return []


def check_async_blocking(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    if not BLOCKING_CALL.search(text):
        return []
    span = enclosing_fn(lines, line_no)
    if span is None or not span[2]:
        return []
    return [Finding(
        path, line_no, "blocking-in-async", "error",
        "async 上下文里做同步阻塞调用，会把整个执行器卡住；换 `spawn_blocking` 或异步等价物",
        text,
    )]


def check_lock_across_await(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    if ".await" not in text:
        return []
    span = enclosing_fn(lines, line_no)
    if span is None or not span[2]:
        return []
    start, _end, _is_async = span
    for i in range(start, line_no - 1):
        candidate = lines[i]
        match = re.search(
            r"let\s+(?:mut\s+)?(\w+)\s*=.*\.(lock|read|write)\s*\(", candidate
        )
        if not match:
            continue
        guard = match.group(1)
        # 只在 `{}` 作用域里被 drop 掉的守卫是安全的；这里只认简单形态。
        body_after = "\n".join(lines[line_no - 1 : _end + 1])
        if re.search(rf"\b{re.escape(guard)}\b", body_after):
            return [Finding(
                path, line_no, "lock-across-await", "error",
                f"锁守卫 `{guard}` 跨过 `.await` 仍然存活；先算出需要的数据并 drop 守卫，再 await",
                text,
            )]
    return []


def check_unbounded_channel(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    if "unbounded_channel" not in text and not re.search(r"\bunbounded\s*\(", text):
        return []
    return [Finding(
        path, line_no, "unbounded-channel", "warn",
        "无界 channel 在消费者变慢时会无上限吃内存；给个容量并处理 `send` 的背压",
        text,
    )]


def check_bare_bool_params(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    if not re.search(r"\bfn\s+\w+", text):
        return []
    # 收集签名（可能跨行到第一个 `)`）
    signature = text
    for extra in lines[line_no : line_no + 6]:
        if ")" in signature:
            break
        signature += " " + extra.strip()
    params = re.search(r"\((.*)\)", signature)
    if not params:
        return []
    bools = re.findall(r":\s*bool\b", params.group(1))
    if len(bools) >= 2:
        return [Finding(
            path, line_no, "bare-bool-param", "warn",
            "同一签名里多个裸 `bool` 参数，调用处读不出含义；换成枚举 / 具名配置结构",
            text,
        )]
    return []


def check_debug_residue(lines: list[str], line_no: int, path: str) -> list[Finding]:
    text = lines[line_no - 1]
    for needle, why in (("dbg!(", "`dbg!` 残留"), ("todo!(", "`todo!` 残留"),
                        ("unimplemented!(", "`unimplemented!` 残留")):
        if needle in text:
            return [Finding(
                path, line_no, "debug-residue", "error",
                f"{why}；提交前删除或改成带理由的 `unreachable!(\"中文原因\")`",
                text,
            )]
    return []


LINE_RULES = (
    check_allow,
    check_safety,
    check_silent_discard,
    check_async_blocking,
    check_lock_across_await,
    check_unbounded_channel,
    check_bare_bool_params,
    check_debug_residue,
)

CLONE_DENSITY_LIMIT = 15


def scan(path: str, added: set[int]) -> list[Finding]:
    try:
        lines = read_lines(path)
    except OSError:
        return []
    findings: list[Finding] = []
    clones = 0
    for line_no in sorted(added):
        if line_no < 1 or line_no > len(lines):
            continue
        for rule in LINE_RULES:
            findings.extend(rule(lines, line_no, path))
        if CLONE_CALL.search(lines[line_no - 1]):
            clones += 1
    if clones > CLONE_DENSITY_LIMIT:
        findings.append(Finding(
            path, 0, "clone-density", "warn",
            f"本文件新增 {clones} 处 `.clone()`；先确认能不能靠引用 / `Arc` / 借用拆分避免",
            "",
        ))
    return findings


def main() -> int:
    parser = argparse.ArgumentParser(description="不编译的 agent 反模式扫描")
    parser.add_argument("--base", default=None, help="对比基线（默认 HEAD）")
    parser.add_argument("--all", action="store_true", help="扫描全部跟踪文件，而不只是改动")
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    parser.add_argument(
        "--deny", choices=("never", "warn", "error"), default=None,
        help="达到哪个级别就返回非零（默认改动扫描为 error，`--all` 为 never）",
    )
    args = parser.parse_args()
    if args.deny is None:
        args.deny = "never" if args.all else "error"

    targets = collect_added_lines(args.base, args.all)
    findings: list[Finding] = []
    for path, added in targets.items():
        findings.extend(scan(path, added))

    order = {"error": 0, "warn": 1, "info": 2}
    findings.sort(key=lambda f: (f.path, f.line, order.get(f.severity, 3)))

    errors = sum(1 for f in findings if f.severity == "error")
    warns = sum(1 for f in findings if f.severity == "warn")

    if args.json:
        print(json.dumps({
            "files": len(targets),
            "errors": errors,
            "warnings": warns,
            "findings": [f.as_dict() for f in findings],
        }, ensure_ascii=False, indent=2))
    else:
        for finding in findings:
            location = f"{finding.path}:{finding.line}" if finding.line else finding.path
            print(f"{location}\t{finding.severity}\t{finding.rule}\t{finding.message}")
        print(f"\n扫描 {len(targets)} 个文件：error {errors} / warn {warns}")

    if errors and args.deny != "never":
        return 1
    if warns and args.deny == "warn":
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
