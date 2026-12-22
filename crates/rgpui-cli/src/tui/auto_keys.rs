//! 自动化按键脚本：把 `RGPUI_TUI_AUTO_KEYS` 解析成按顺序注入的真实平台事件。
//!
//! 仅用于验收 / CI 冒烟：脚本在控制台启动后由后台任务逐条通过
//! `window.dispatch_event` 注入，走的是与真实终端完全相同的焦点与按键派发链路。
//!
//! 语法：空白分隔的步骤，依次执行：
//! - 单字符（如 `j`、`R`、`q`）或命名键（`f2` / `up` / `down` / `enter` / `escape` /
//!   `space` / `tab` / `backspace` / `home` / `end` / `pageup` / `pagedown`；
//!   `esc` / `pgup` / `pgdn` 为别名）；
//! - `wait:<ms>`：等待后台任务输出或帧刷新；
//! - `type:<文本>`：逐字符键入（不含空格，多个词用 `space` 连接）；
//! - `wheel-up` / `wheel-down`：滚轮一格（rgpui 约定向上为正）；
//! - `click:<x>,<y>`：在窗口坐标 (x,y) 处左键点击（用于验证按钮鼠标命中）；
//! - `drag:<x1>,<y1>,<x2>,<y2>`：在窗口坐标从 (x1,y1) 按住左键拖到 (x2,y2)
//!   （用于验证日志/路径的字符级框选）。

use rgpui::Keystroke;

/// 按键脚本中的单步动作。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum AutoStep {
    /// 按下某键（经窗口派发到焦点视图）。
    Key(Keystroke),
    /// 等待若干毫秒。
    Wait(u64),
    /// 滚轮一格：正数向上、负数向下。
    Wheel(f32),
    /// 左键点击窗口坐标 (x, y)。
    Click(f32, f32),
    /// 左键从 (x1, y1) 拖到 (x2, y2)。
    Drag(f32, f32, f32, f32),
}

/// 解析按键脚本；空串返回空列表，无法识别的 token 忽略（测试脚本笔误不应让控制台崩溃）。
pub(super) fn parse(script: &str) -> Vec<AutoStep> {
    let mut steps = Vec::new();
    for token in script.split_whitespace() {
        if let Some(ms) = token.strip_prefix("wait:") {
            if let Ok(ms) = ms.parse::<u64>() {
                steps.push(AutoStep::Wait(ms));
            }
            continue;
        }
        match token {
            "wheel-up" | "wheelup" => {
                steps.push(AutoStep::Wheel(3.0));
                continue;
            }
            "wheel-down" | "wheeldown" => {
                steps.push(AutoStep::Wheel(-3.0));
                continue;
            }
            _ => {}
        }
        if let Some(spec) = token.strip_prefix("click:") {
            let coords: Vec<&str> = spec.split(',').collect();
            if coords.len() == 2
                && let (Ok(x), Ok(y)) = (coords[0].parse::<f32>(), coords[1].parse::<f32>())
            {
                steps.push(AutoStep::Click(x, y));
            }
            continue;
        }
        if let Some(spec) = token.strip_prefix("drag:") {
            let coords: Vec<&str> = spec.split(',').collect();
            if coords.len() == 4
                && let (Ok(x1), Ok(y1), Ok(x2), Ok(y2)) = (
                    coords[0].parse::<f32>(),
                    coords[1].parse::<f32>(),
                    coords[2].parse::<f32>(),
                    coords[3].parse::<f32>(),
                )
            {
                steps.push(AutoStep::Drag(x1, y1, x2, y2));
            }
            continue;
        }
        if let Some(text) = token.strip_prefix("type:") {
            steps.extend(text.chars().map(|ch| AutoStep::Key(char_keystroke(ch))));
            continue;
        }
        if let Some(spec) = token.strip_prefix("key:") {
            if let Ok(keystroke) = Keystroke::parse(spec) {
                steps.push(AutoStep::Key(keystroke.with_simulated_ime()));
            }
            continue;
        }
        if let Some(step) = token_step(token) {
            steps.push(step);
        }
    }
    steps
}

/// 单个 token → 按键步骤（白名单里的命名键、单字符；其余忽略）。
fn token_step(token: &str) -> Option<AutoStep> {
    let canonical = match token {
        "esc" => "escape",
        "pgup" => "pageup",
        "pgdn" => "pagedown",
        "ret" => "enter",
        other if other.chars().count() == 1 => {
            return Some(AutoStep::Key(char_keystroke(other.chars().next()?)));
        }
        other => other,
    };
    // `Keystroke::parse` 对任意单词都会成功（当作键名），所以命名键必须按白名单收，
    // 否则脚本里拼错的 token 会被注入成无意义的按键。
    if !matches!(
        canonical,
        "f2" | "up"
            | "down"
            | "left"
            | "right"
            | "enter"
            | "escape"
            | "space"
            | "tab"
            | "backspace"
            | "delete"
            | "insert"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
    ) {
        return None;
    }
    let keystroke = Keystroke::parse(canonical).ok()?.with_simulated_ime();
    Some(AutoStep::Key(keystroke))
}

/// 字符 → 按键：空格用 `space` 键（与真实终端一致），其余按 `Keystroke::parse` 规则
/// （大写字母自动带 shift，输入视图通过 `key_char` 取到大写字符）。
fn char_keystroke(ch: char) -> Keystroke {
    let source = if ch == ' ' {
        "space".to_string()
    } else {
        ch.to_string()
    };
    Keystroke::parse(&source)
        .unwrap_or_else(|_| Keystroke {
            key: source,
            ..Default::default()
        })
        .with_simulated_ime()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 脚本里的按键步骤统一取出 `(key, key_char, shift)` 便于断言。
    fn keys(steps: &[AutoStep]) -> Vec<(String, Option<String>, bool)> {
        steps
            .iter()
            .filter_map(|step| match step {
                AutoStep::Key(k) => Some((k.key.clone(), k.key_char.clone(), k.modifiers.shift)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn parses_named_keys_and_aliases() {
        let steps = parse("down up enter space esc pgup pgdn");
        let parsed = keys(&steps);
        assert_eq!(parsed.len(), 7, "{steps:?}");
        assert_eq!(parsed[0].0, "down");
        assert_eq!(parsed[2].0, "enter");
        assert_eq!(parsed[3].0, "space");
        assert_eq!(parsed[3].1.as_deref(), Some(" "));
        assert_eq!(parsed[4].0, "escape");
        assert_eq!(parsed[5].0, "pageup");
        assert_eq!(parsed[6].0, "pagedown");
    }

    #[test]
    fn capital_letter_sets_shift_and_uppercase_key_char() {
        let parsed = keys(&parse("r R G"));
        assert_eq!(parsed[0], ("r".into(), Some("r".into()), false));
        assert_eq!(parsed[1], ("r".into(), Some("R".into()), true));
        assert_eq!(parsed[2], ("g".into(), Some("G".into()), true));
    }

    #[test]
    fn type_splits_characters_and_waits_between_steps() {
        let steps = parse("type:--help wait:250 type:a space");
        assert_eq!(steps.len(), 2 + 1 + 4 + 1 + 1, "{steps:?}");
        assert!(matches!(steps[6], AutoStep::Wait(250)));
        let parsed = keys(&steps);
        let typed: String = parsed
            .iter()
            .take(6)
            .filter_map(|(_, key_char, _)| key_char.clone())
            .collect();
        assert_eq!(typed, "--help");
        assert_eq!(parsed[7].1.as_deref(), Some(" "));
    }

    #[test]
    fn click_step_parses_coordinates() {
        assert_eq!(parse("click:60,340"), vec![AutoStep::Click(60.0, 340.0)]);
        assert_eq!(parse("click:12.5,8"), vec![AutoStep::Click(12.5, 8.0)]);
        // 非法坐标忽略，不崩溃。
        assert!(parse("click:bad,340 click:1,2,3").is_empty());
    }

    #[test]
    fn wheel_and_explicit_key_steps() {
        let steps = parse("wheel-up key:shift-r wheel-down");
        assert_eq!(
            steps,
            vec![
                AutoStep::Wheel(3.0),
                AutoStep::Key(
                    Keystroke::parse("shift-r")
                        .expect("合法按键")
                        .with_simulated_ime()
                ),
                AutoStep::Wheel(-3.0),
            ]
        );
    }

    #[test]
    fn unknown_tokens_and_bad_waits_are_ignored() {
        assert!(parse("").is_empty());
        assert!(parse("wait:abc nonsense wait:-5 type:").is_empty());
    }
}
