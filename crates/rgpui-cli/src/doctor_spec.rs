//! 组件平台声明校验器：`rgpui doctor plugin [PATH]`。
//!
//! 与 [`crate::doctor`] 的「环境检查」不同，这里校验**组件自己的声明**是否自洽：
//! `Cargo.toml` 的 `[package.metadata.rgpui]` 是权威，crate 文档与 README 的平台
//! 矩阵必须与之一致；声明 `full` 要有可点开的 evidence；声明 `compile-only`/`full`
//! 的平台要有源码 cfg 分支与 CI 编译门禁。
//!
//! 规则来自 `docs/plugin-platform-spec.md`（schema = 1），每一条都对应一次真实
//! 踩过的漂移：三处矩阵不一致、full 无证据、声明支持但代码里没有 cfg 分支。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::platform::Check;

/// 规范 §1 定义的平台 ID，与 `#[cfg(target_os = "...")]` 一一对应。
const PLATFORM_IDS: &[&str] = &["windows", "linux", "macos", "android", "ios", "web"];

/// 规范 §2 定义的四级支持等级。
const LEVELS: &[&str] = &["full", "compile-only", "stub", "none"];

/// 归一化平台名：去反引号、转小写（`macOS` → `macos`）。
fn norm_platform(s: &str) -> String {
    s.trim().trim_matches('`').to_ascii_lowercase()
}

/// 归一化等级：去反引号、转小写。
fn norm_level(s: &str) -> String {
    s.trim().trim_matches('`').to_ascii_lowercase()
}

#[derive(Debug, Clone)]
struct Decl {
    level: String,
    evidence: Option<String>,
}

struct Manifest {
    package: String,
    schema: Option<u32>,
    platforms: BTreeMap<String, Decl>,
    lib: PathBuf,
    readme: PathBuf,
}

fn parse_manifest(root: &Path) -> Result<Manifest> {
    let path = root.join("Cargo.toml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("读取 {} 失败", path.display()))?;
    let value: toml::Value =
        toml::from_str(&text).with_context(|| format!("解析 {} 失败", path.display()))?;

    let package = value
        .get("package")
        .and_then(|v| v.get("name"))
        .and_then(toml::Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    let lib = value
        .get("lib")
        .and_then(|v| v.get("path"))
        .and_then(toml::Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("src/lib.rs"));

    let meta = value
        .get("package")
        .and_then(|v| v.get("metadata"))
        .and_then(|v| v.get("rgpui"));

    let schema = meta
        .and_then(|v| v.get("schema"))
        .and_then(toml::Value::as_integer)
        .and_then(|i| u32::try_from(i).ok());

    let mut platforms = BTreeMap::new();
    if let Some(table) = meta
        .and_then(|v| v.get("platforms"))
        .and_then(toml::Value::as_table)
    {
        for (name, pv) in table {
            let level = pv
                .get("level")
                .and_then(toml::Value::as_str)
                .unwrap_or("")
                .to_string();
            let evidence = pv
                .get("evidence")
                .and_then(toml::Value::as_str)
                .map(str::to_string);
            platforms.insert(norm_platform(name), Decl { level, evidence });
        }
    }

    Ok(Manifest {
        package,
        schema,
        platforms,
        lib,
        readme: PathBuf::from("README.md"),
    })
}

/// 从 Markdown 文本解析平台矩阵：返回 `平台 -> 等级`。
///
/// 同时识别 crate 文档行（`//! | Windows | full | ... |`）与 README 表格行
/// （`| Windows | `full` | ... |`）。只认第一列是已知平台 ID 的行，表头与分隔行
/// 自然被跳过。
fn parse_matrix(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches("//!").trim();
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        if cells.len() < 4 {
            continue;
        }
        let name = norm_platform(cells[1]);
        if !PLATFORM_IDS.contains(&name.as_str()) {
            continue;
        }
        let level = norm_level(cells[2]);
        if LEVELS.contains(&level.as_str()) {
            out.insert(name, level);
        }
    }
    out
}

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files(&p, ext, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

/// 去掉 YAML 整行注释后再做 CI 证据匹配。
///
/// 注释里的 target triple（如 `# cargo check --target aarch64-linux-android`）不是
/// 真正的编译门禁，直接全文 `contains` 会让它骗过校验器造成假阳性。只过滤整行
/// 注释（行首空白后为 `#`），保留行内注释前的真实配置。
fn strip_yaml_comments(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 某平台在 CI 里可接受的证据串（target triple 或 runner 标签）。
///
/// 只认硬证据：target triple 片段或 CI runner 标签。**不要用裸平台名**——
/// `android` 会命中 job 名、注释、文档路径，即使 target 被改坏也误判为通过。
fn ci_hints(platform: &str) -> &'static [&'static str] {
    match platform {
        "windows" => &["x86_64-pc-windows-msvc", "windows-latest", "windows-"],
        "linux" => &["x86_64-unknown-linux-gnu", "ubuntu-latest", "ubuntu-"],
        "macos" => &["apple-darwin", "macos-latest", "macos-"],
        "android" => &[
            "aarch64-linux-android",
            "armv7-linux-androideabi",
            "x86_64-linux-android",
        ],
        "ios" => &["aarch64-apple-ios", "apple-ios"],
        "web" => &["wasm32-unknown-unknown"],
        _ => &[],
    }
}

/// 某平台在源码里应出现的 cfg 片段。
fn cfg_hint(platform: &str) -> &'static str {
    match platform {
        "windows" => "target_os = \"windows\"",
        "linux" => "target_os = \"linux\"",
        "macos" => "target_os = \"macos\"",
        "android" => "target_os = \"android\"",
        "ios" => "target_os = \"ios\"",
        "web" => "target_arch = \"wasm32\"",
        _ => "",
    }
}

/// 从 crate 目录向上找 Git 仓库根；找不到就返回 crate 目录本身。
///
/// README、evidence 文档、CI workflow 都在仓库根，而 crate 文档与 `src/` 在
/// crate 目录。第三方组件可能是单 crate 仓库（两者相同）也可能是 workspace
/// 子成员（两者不同），所以两条路径都要留。
fn find_repo_root(crate_dir: &Path) -> PathBuf {
    let mut cur = Some(crate_dir);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        cur = dir.parent();
    }
    crate_dir.to_path_buf()
}

/// 相对 crate 目录解析，找不到则回退到仓库根。
fn resolve(base: &Path, repo: &Path, rel: &Path) -> PathBuf {
    let a = base.join(rel);
    if a.exists() { a } else { repo.join(rel) }
}

/// 运行全部检查。返回 `Vec<Check>`，交给 `render::doctor_plugin` 打印。
pub fn checks(root: &Path) -> Result<(String, Vec<Check>)> {
    let m = parse_manifest(root)?;
    let package = m.package.clone();
    let repo = find_repo_root(root);
    let mut out = Vec::new();

    // 1. schema
    match m.schema {
        Some(1) => out.push(Check::ok("metadata schema", "schema = 1")),
        Some(v) => out.push(Check::fail(
            "metadata schema",
            format!("schema = {v}"),
            "本规范当前只定义 schema = 1",
        )),
        None => out.push(Check::fail(
            "metadata schema",
            "缺少 [package.metadata.rgpui] 或 schema 字段",
            "按 docs/plugin-platform-spec.md §3 补齐 metadata",
        )),
    }

    // 2. 至少声明一个平台 + 等级合法
    if m.platforms.is_empty() {
        out.push(Check::fail(
            "平台声明",
            "没有声明任何平台",
            "补 [package.metadata.rgpui.platforms]",
        ));
    }
    for (name, decl) in &m.platforms {
        if LEVELS.contains(&decl.level.as_str()) {
            out.push(Check::ok(format!("等级 {name}"), &decl.level));
        } else {
            out.push(Check::fail(
                format!("等级 {name}"),
                format!("非法等级 {:?}", decl.level),
                format!("等级须为 {}", LEVELS.join(" / ")),
            ));
        }
    }

    // 3. 三处矩阵一致（metadata 权威 vs crate 文档 vs README）
    let doc_text = std::fs::read_to_string(resolve(root, &repo, &m.lib)).unwrap_or_default();
    let docs = parse_matrix(&doc_text);
    let readme_text = std::fs::read_to_string(resolve(root, &repo, &m.readme)).unwrap_or_default();
    let readme = parse_matrix(&readme_text);

    if docs.is_empty() {
        out.push(Check::fail(
            "文档矩阵",
            format!("{} 未解析到平台表格", m.lib.display()),
            "在 crate 文档（//!）写平台矩阵表",
        ));
    }
    if readme.is_empty() {
        out.push(Check::fail(
            "README 矩阵",
            "README.md 未解析到平台表格",
            "在 README 写平台矩阵表",
        ));
    }
    for (name, decl) in &m.platforms {
        for (where_, matrix) in [("crate 文档", &docs), ("README", &readme)] {
            match matrix.get(name) {
                Some(level) if level == &decl.level => {
                    out.push(Check::ok(format!("矩阵 {name}/{where_}"), level));
                }
                Some(level) => out.push(Check::fail(
                    format!("矩阵 {name}/{where_}"),
                    format!("声明 {}，文档写 {}", decl.level, level),
                    "以 Cargo.toml metadata 为准，同步文档",
                )),
                None => out.push(Check::fail(
                    format!("矩阵 {name}/{where_}"),
                    "缺失该平台行",
                    "补上与 metadata 一致的等级",
                )),
            }
        }
    }
    // 文档里多出的平台（metadata 未声明）：两个来源去重后统一报。
    let mut extra = BTreeSet::new();
    for name in docs.keys().chain(readme.keys()) {
        if !m.platforms.contains_key(name) {
            extra.insert(name.clone());
        }
    }
    for name in extra {
        out.push(Check::fail(
            format!("矩阵 {name}/多余"),
            "文档声明了平台但 metadata 未声明",
            "在 metadata 补声明，或从文档删除",
        ));
    }

    // 4. full 必有 evidence 且指向的文件存在
    for (name, decl) in &m.platforms {
        if decl.level != "full" {
            continue;
        }
        let Some(evidence) = &decl.evidence else {
            out.push(Check::fail(
                format!("evidence {name}"),
                "声明 full 但没有 evidence",
                "补 evidence 指向验证记录（规范 §2）",
            ));
            continue;
        };
        let rel = evidence.split('#').next().unwrap_or(evidence).trim();
        if resolve(root, &repo, Path::new(rel)).exists() {
            out.push(Check::ok(format!("evidence {name}"), evidence));
        } else {
            out.push(Check::fail(
                format!("evidence {name}"),
                format!("evidence 指向的文件不存在: {rel}"),
                "补上验证记录文件或修正 evidence 路径",
            ));
        }
    }

    // 5. 源码 cfg 与 CI 门禁（full / compile-only 才强制）
    let mut src_files = Vec::new();
    collect_files(&root.join("src"), "rs", &mut src_files);
    let src_text = src_files
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect::<Vec<_>>()
        .join("\n");

    let mut ci_text = String::new();
    let workflows = resolve(root, &repo, Path::new(".github/workflows"));
    let mut ci_files = Vec::new();
    collect_files(&workflows, "yml", &mut ci_files);
    collect_files(&workflows, "yaml", &mut ci_files);
    for p in &ci_files {
        if let Ok(t) = std::fs::read_to_string(p) {
            ci_text.push_str(&strip_yaml_comments(&t));
            ci_text.push('\n');
        }
    }

    for (name, decl) in &m.platforms {
        if !matches!(decl.level.as_str(), "full" | "compile-only") {
            continue;
        }
        let cfg = cfg_hint(name);
        if !cfg.is_empty() && src_text.contains(cfg) {
            out.push(Check::ok(format!("源码 cfg {name}"), cfg));
        } else if decl.level == "full" {
            out.push(Check::fail(
                format!("源码 cfg {name}"),
                format!("声明 full 但源码未见 {cfg:?}"),
                "该平台的 cfg 分支可能缺失（规范 §2 逐层核对）",
            ));
        } else {
            // compile-only 允许走 cfg(not(any(...))) 降级分支（如 macOS），
            // 不强制出现显式 target_os —— 能编译即达成 compile-only 契约。
            out.push(Check::ok(
                format!("源码 cfg {name}"),
                "compile-only 允许走降级分支",
            ));
        }
        let hints = ci_hints(name);
        if hints.iter().any(|h| ci_text.contains(h)) {
            out.push(Check::ok(
                format!("CI 背书 {name}"),
                "找到 target/runner 证据",
            ));
        } else {
            out.push(Check::fail(
                format!("CI 背书 {name}"),
                "CI 未见该平台的编译门禁",
                format!("在 CI 加 check（提示: {}）", hints.join(" / ")),
            ));
        }
    }

    Ok((package, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_strips_backticks_and_case() {
        assert_eq!(norm_platform(" Windows "), "windows");
        assert_eq!(norm_platform("`macOS`"), "macos");
        assert_eq!(norm_level(" `full` "), "full");
    }

    #[test]
    fn parse_matrix_reads_doc_and_readme_rows() {
        let doc = "//! 平台表\n//! | Windows | full | backend | note |\n\
                   //! | Android | `compile-only` | none | x |\n";
        let m = parse_matrix(doc);
        assert_eq!(m.get("windows").map(String::as_str), Some("full"));
        assert_eq!(m.get("android").map(String::as_str), Some("compile-only"));
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn parse_matrix_ignores_non_platform_rows() {
        let md = "| 依赖 | 版本 |\n| --- | --- |\n| foo | 1.0 |\n| Linux | `none` | x |\n";
        let m = parse_matrix(md);
        assert_eq!(m.len(), 1);
        assert_eq!(m.get("linux").map(String::as_str), Some("none"));
    }

    #[test]
    fn cfg_and_ci_hints_cover_all_ids() {
        for id in PLATFORM_IDS {
            assert!(!cfg_hint(id).is_empty(), "缺少 {id} 的 cfg 提示");
            assert!(!ci_hints(id).is_empty(), "缺少 {id} 的 CI 提示");
        }
    }

    /// 注释里的 target triple 不算 CI 背书——真实踩过的假阳性：
    /// ci.yml 注释有一行 `# cargo check --target aarch64-linux-android`，
    /// 就算删掉真正的 job 校验器仍判 Android 通过。
    #[test]
    fn strip_yaml_comments_drops_commented_triples() {
        let yaml = "jobs:\n\
                    # cargo check --target aarch64-linux-android\n\
                    build:\n\
                      targets: [x86_64-pc-windows-msvc]\n";
        let stripped = strip_yaml_comments(yaml);
        assert!(
            !stripped.contains("aarch64-linux-android"),
            "注释里的 triple 应被过滤"
        );
        assert!(
            stripped.contains("x86_64-pc-windows-msvc"),
            "真实配置应保留"
        );
        assert!(
            ci_hints("android").iter().any(|h| yaml.contains(h)),
            "原文确实含假阳性证据"
        );
        assert!(
            !ci_hints("android").iter().any(|h| stripped.contains(h)),
            "过滤后不应再匹配到任何 Android 证据"
        );
    }

    #[test]
    fn strip_yaml_comments_keeps_inline_trailing_comment() {
        let yaml = "  targets: [aarch64-linux-android] # 这是真配置\n";
        let stripped = strip_yaml_comments(yaml);
        assert!(
            stripped.contains("aarch64-linux-android"),
            "行内注释前的真实配置须保留"
        );
    }
}
