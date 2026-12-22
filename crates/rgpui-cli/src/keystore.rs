//! Android release 签名证书：调用 JDK 自带 `keytool` 生成 PKCS12 keystore，
//! 并写入 `android/keystore.properties`（已被模板 `.gitignore` 忽略）。
//!
//! 自动生成的口令只打印一次并写入本地 properties；keystore 与口令丢失后无法再为
//! 已发布应用升级，命令输出会明确提示备份。

use anyhow::{Context, Result};
use console::style;
use rand::RngExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::output::{LogLevel, Output};

/// `rgpui android keystore` 的参数。
pub struct KeystoreOptions {
    /// 证书别名，默认取 crate 的 lib 名。
    pub alias: Option<String>,
    /// 有效期（天），默认 9125（25 年，满足商店最低要求）。
    pub validity_days: u32,
    /// 指定口令；不传时自动生成强随机口令。
    pub password: Option<String>,
    /// 覆盖已存在的 keystore / keystore.properties。
    pub force: bool,
}

impl KeystoreOptions {
    /// 面板用默认参数：别名取 lib 名、有效期 25 年、口令自动生成、不覆盖已有证书。
    pub fn with_defaults() -> Self {
        Self {
            alias: None,
            validity_days: 9125,
            password: None,
            force: false,
        }
    }
}

/// 生成 Android release 签名证书并写入 `android/keystore.properties`。
pub fn run(opts: KeystoreOptions, out: &Arc<dyn Output>) -> Result<()> {
    let project_dir = PathBuf::from(".");
    let cargo_toml = project_dir.join("Cargo.toml");
    if !cargo_toml.exists() {
        anyhow::bail!("当前目录没有 Cargo.toml，请在 Rust 项目根目录运行");
    }
    let (package_name, lib_name) = crate::android::read_project_names(&cargo_toml)?;
    let android_dir = project_dir.join("android");
    if !android_dir.exists() {
        anyhow::bail!("android/ 目录不存在，请先运行 rgpui android init");
    }

    let alias = opts
        .alias
        .unwrap_or_else(|| lib_name.clone())
        .trim()
        .to_string();
    if alias.is_empty() {
        anyhow::bail!("--alias 不能为空");
    }
    if !alias
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        anyhow::bail!("--alias 只允许 ASCII 字母、数字、下划线、连字符和点");
    }
    if opts.validity_days == 0 {
        anyhow::bail!("--validity 必须大于 0 天");
    }
    if let Some(password) = &opts.password
        && password.is_empty()
    {
        anyhow::bail!("--password 不能为空");
    }

    let store_name = format!("{lib_name}-release.keystore");
    let store_path = android_dir.join(&store_name);
    let props_path = android_dir.join("keystore.properties");
    if (store_path.exists() || props_path.exists()) && !opts.force {
        anyhow::bail!(
            "{} 或 {} 已存在；重建证书会导致已发布应用无法升级，确需覆盖请加 --force",
            store_path.display(),
            props_path.display()
        );
    }

    let (password, generated) = match opts.password {
        Some(password) => (password, false),
        None => (generate_password(24), true),
    };

    out.log(
        "",
        LogLevel::Info,
        &format!("{} 生成 Android release 签名证书...", style("🔐").cyan()),
    );

    let keytool = find_keytool()?;
    if opts.force && store_path.exists() {
        std::fs::remove_file(&store_path)
            .with_context(|| format!("无法删除旧证书 {}", store_path.display()))?;
    }
    let dname = format!(
        "CN={alias}, OU=Mobile, O={}, L=Unknown, ST=Unknown, C=CN",
        crate::android::display_name(&package_name)
    );
    let output = Command::new(&keytool)
        .args([
            "-genkeypair",
            "-v",
            "-storetype",
            "PKCS12",
            "-keystore",
            store_path.to_string_lossy().as_ref(),
            "-alias",
            &alias,
            "-keyalg",
            "RSA",
            "-keysize",
            "2048",
            "-validity",
            &opts.validity_days.to_string(),
            "-storepass",
            &password,
            "-keypass",
            &password,
            "-dname",
            &dname,
            "-noprompt",
        ])
        .output()
        .with_context(|| {
            format!(
                "无法运行 keytool（{}）；请确认已安装 JDK 并将 keytool 加入 PATH，或设置 JAVA_HOME",
                keytool.display()
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("keytool 生成证书失败：\n{}", stderr.trim());
    }

    let props = render_properties(&store_name, &password, &alias);
    crate::new::write_file(&props_path, &props)?;

    out.log(
        "",
        LogLevel::Ok,
        &format!("  {} 证书: {}", style("✓").green(), store_path.display()),
    );
    out.log(
        "",
        LogLevel::Ok,
        &format!("  {} 配置: {}", style("✓").green(), props_path.display()),
    );
    out.log(
        "",
        LogLevel::Ok,
        &format!("  {} 别名: {}", style("✓").green(), alias),
    );
    out.log(
        "",
        LogLevel::Ok,
        &format!("  {} 有效期: {} 天", style("✓").green(), opts.validity_days),
    );
    if generated {
        out.log(
            "",
            LogLevel::Warn,
            &format!("  {} 自动生成的口令: {}", style("!").yellow(), password),
        );
    }
    out.log(
        "",
        LogLevel::Warn,
        &format!(
            "  {} 请立即把证书文件与口令备份到安全位置；丢失后无法为已发布应用升级。",
            style("!").yellow()
        ),
    );
    out.log(
        "",
        LogLevel::Info,
        &format!(
            "  {} 两个文件都已被 .gitignore 忽略，切勿提交到仓库。",
            style("i").cyan()
        ),
    );
    out.log(
        "",
        LogLevel::Info,
        &format!(
            "\n下一步：运行 {} 构建正式包",
            style("rgpui android build --release").bold()
        ),
    );
    Ok(())
}

/// 生成 `keystore.properties` 内容（供 Gradle 的 `signingConfigs.release` 读取）。
pub(crate) fn render_properties(store_file: &str, password: &str, alias: &str) -> String {
    format!(
        "# 由 rgpui android keystore 生成（已被 .gitignore 忽略，切勿提交）\n\
         storeFile={store_file}\n\
         storePassword={password}\n\
         keyAlias={alias}\n\
         keyPassword={password}\n"
    )
}

/// 生成随机口令：去掉 0/O、1/l/I 等易混淆字符，方便用户抄写备份。
fn generate_password(length: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = rand::rng();
    (0..length)
        .map(|_| CHARS[rng.random_range(0..CHARS.len())] as char)
        .collect()
}

/// 查找 JDK 的 keytool：优先 `JAVA_HOME/bin/keytool`，否则交给 PATH。
fn find_keytool() -> Result<PathBuf> {
    let exe = if cfg!(windows) {
        "keytool.exe"
    } else {
        "keytool"
    };
    if let Ok(java_home) = std::env::var("JAVA_HOME") {
        let candidate = Path::new(&java_home).join("bin").join(exe);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    Ok(PathBuf::from(exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_contains_all_signing_fields() {
        let props = render_properties("demo-release.keystore", "secret123", "demo");
        assert!(props.contains("storeFile=demo-release.keystore"));
        assert!(props.contains("storePassword=secret123"));
        assert!(props.contains("keyAlias=demo"));
        assert!(props.contains("keyPassword=secret123"));
        assert!(props.ends_with('\n'));
    }

    #[test]
    fn generated_password_is_long_and_unambiguous() {
        let password = generate_password(24);
        assert_eq!(password.chars().count(), 24);
        assert!(
            password
                .chars()
                .all(|c| c.is_ascii_alphanumeric() && !"0O1lI".contains(c)),
            "不应包含易混淆字符: {password}"
        );
    }
}
