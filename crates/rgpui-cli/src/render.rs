//! doctor 输出渲染：单个平台或全部平台。

use anyhow::Result;
use console::style;

use crate::platform::{Check, Platform};

/// 检查单个平台并打印。
pub fn doctor_one(platform: &dyn Platform) -> Result<()> {
    println!(
        "{}",
        style(format!("检查 {} 平台环境...\n", platform.name()))
            .bold()
            .cyan()
    );
    let checks = platform.doctor()?;
    let all_ok = print_checks(&checks);
    println!();
    if all_ok {
        println!(
            "{}",
            style(format!("{} 平台环境全部通过！", platform.name()))
                .bold()
                .green()
        );
    } else {
        println!(
            "{}",
            style("部分检查未通过，请按上方建议修复后重试。")
                .bold()
                .red()
        );
    }
    Ok(())
}

/// 检查全部平台（或指定一个）并打印汇总。
pub fn doctor_all(platforms: &[Box<dyn Platform>], only: Option<&str>) -> Result<()> {
    let targets: Vec<&dyn Platform> = match only {
        Some(name) => platforms
            .iter()
            .map(|p| p.as_ref())
            .filter(|p| p.name() == name)
            .collect(),
        None => platforms.iter().map(|p| p.as_ref()).collect(),
    };
    if targets.is_empty() {
        anyhow::bail!(
            "未知平台 {only:?}（可选：{}）",
            platforms
                .iter()
                .map(|p| p.name())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    let mut total = 0;
    let mut failed = 0;
    for platform in targets {
        println!(
            "\n{}",
            style(format!("━━ {} ━━", platform.name())).bold().cyan()
        );
        for check in platform.doctor()? {
            total += 1;
            if !check.ok {
                failed += 1;
            }
            print_check(&check);
        }
    }
    println!();
    if failed == 0 {
        println!(
            "{}",
            style(format!("全部通过（{total} 项）。")).bold().green()
        );
    } else {
        println!(
            "{}",
            style(format!(
                "{failed}/{total} 项未通过，请按上方建议修复后重试。"
            ))
            .bold()
            .red()
        );
    }
    Ok(())
}

fn print_checks(checks: &[Check]) -> bool {
    let mut all_ok = true;
    for check in checks {
        if !check.ok {
            all_ok = false;
        }
        print_check(check);
    }
    all_ok
}

fn print_check(check: &Check) {
    let icon = if check.ok {
        style("  ✅").green()
    } else {
        style("  ❌").red()
    };
    println!("{} {} {}", icon, check.name, style(&check.detail).dim());
    if let Some(fix) = &check.fix {
        println!("     {} {}", style("→").yellow(), style(fix).dim());
    }
}

/// 校验组件平台声明（`rgpui doctor plugin [PATH] [--strict]`）。
///
/// 与平台环境检查共用 Check 渲染。默认仅诊断、退出码恒为 0；`--strict` 下有任一
/// 项未通过即返回 Err（由 `main` 转成非零退出码），供 CI 当门禁使用（规范 §9）。
pub fn doctor_plugin(root: &std::path::Path, strict: bool) -> Result<()> {
    let name = root
        .canonicalize()
        .unwrap_or_else(|_| root.to_path_buf())
        .display()
        .to_string();
    println!(
        "{}",
        style(format!("校验组件平台声明: {name}\n")).bold().cyan()
    );
    let (package, checks) = crate::doctor_spec::checks(root)?;
    println!("{}", style(format!("组件: {package}")).dim());
    let failed = checks.iter().filter(|c| !c.ok).count();
    for check in &checks {
        print_check(check);
    }
    println!();
    if failed == 0 {
        println!(
            "{}",
            style(format!("平台声明自洽（{} 项通过）。", checks.len()))
                .bold()
                .green()
        );
    } else {
        println!(
            "{}",
            style(format!(
                "{failed}/{} 项未通过：声明不可信，调用方按未声明处理。",
                checks.len()
            ))
            .bold()
            .red()
        );
    }
    if strict && failed > 0 {
        anyhow::bail!(
            "strict 模式：{failed}/{} 项平台声明校验未通过",
            checks.len()
        );
    }
    Ok(())
}
