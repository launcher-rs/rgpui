//! Lottie 属性表达式子集：词法、语法树与确定性求值。
//!
//! Lottie 属性携带 `"x": "..."` 字符串时，该表达式覆盖关键帧结果。本模块实现
//! 一个纯 Rust、零新依赖的 JavaScript 数学子集，覆盖常见导出器与手写表达式：
//!
//! - 顶层绑定：`time`（秒，`frame / fps`）、`frame`（合成帧号）、`fps`、`value`（当前属性关键帧值）、
//!   `thisComp.width` / `thisComp.height` / `thisComp.duration` / `thisComp.frameDuration`；
//! - 运算：`+ - * / % ^`（`^` 为幂）、比较 `== != < <= > >=`、逻辑 `&& || !`、三元 `? :`、
//!   数组字面量与下标 `value[0]`、`Math.*` 常用函数与常量；字符串 `+` 拼接（用于文本属性）；
//! - 语句：`var x = ...;` 与重新赋值 `x = ...;`，以最后一个表达式结果作为属性值；
//! - 内建函数：`clamp`、`linear`、`ease`、`degreesToRadians`、`radiansToDegrees`、
//!   `valueAtTime`、`loopOut("cycle" | "pingpong" | "offset", numKeyframes)` 与确定性 `wiggle`；
//! - 路径属性表达式：`createPath(vertices, inTangents, outTangents, isClosed)` 构造路径，
//!   读取基准路径的 `value.vertices` / `value.inTangents` / `value.outTangents` /
//!   `value.isClosed`（点数组字面量 `[[x, y], ...]` 与 `length`、`pts[i][j]` 下标可用）。
//!
//! 设计约束：表达式永不读取系统时钟、不提供 `random()`，同帧同上下文逐 bit 一致；
//! 解析与求值都有源码长度、Token 数、语句数、递归深度与变量数上限，失败或遇到不支持的
//! 语法/函数时回退到关键帧结果，不 panic 也不阻断整个合成解析。

use std::collections::HashMap;

use super::model::{LottiePathData, LottieProperty, LottieValue};

/// 表达式源码字节上限（防御超长输入）。
const MAX_SOURCE_BYTES: usize = 4096;
/// Token 数量上限。
const MAX_TOKENS: usize = 512;
/// 语句数量上限。
const MAX_STATEMENTS: usize = 64;
/// 表达式递归深度上限。
const MAX_DEPTH: usize = 48;
/// 数组字面量元素上限（路径顶点数组按每个顶点一项计）。
const MAX_ARRAY_LEN: usize = 64;
/// 变量表容量上限。
const MAX_VARS: usize = 48;
/// 函数调用实参数量上限。
const MAX_CALL_ARGS: usize = 8;

/// 属性表达式求值上下文：合成帧率、尺寸与帧区间（供 `time` 与 `thisComp.*` 使用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LottieEvalContext {
    /// 合成帧率（帧/秒，必须为正）。
    pub frame_rate: f32,
    /// 合成宽度。
    pub width: f32,
    /// 合成高度。
    pub height: f32,
    /// 合成起始帧。
    pub in_point: f32,
    /// 合成结束帧（不含）。
    pub out_point: f32,
}

impl Default for LottieEvalContext {
    fn default() -> Self {
        Self {
            frame_rate: 60.0,
            width: 0.0,
            height: 0.0,
            in_point: 0.0,
            out_point: 0.0,
        }
    }
}

impl LottieEvalContext {
    /// 以给定帧率创建上下文，其余合成字段保持默认（0）；非法帧率回退到 60。
    pub fn new(frame_rate: f32) -> Self {
        let frame_rate = if frame_rate.is_finite() && frame_rate > 0.0 {
            frame_rate
        } else {
            60.0
        };
        Self {
            frame_rate,
            ..Self::default()
        }
    }

    /// 帧号换算为秒：`frame / frame_rate`。
    fn time(&self, frame: f32) -> f32 {
        frame / self.frame_rate.max(1e-6)
    }

    /// 合成时长（秒）。
    fn duration(&self) -> f32 {
        ((self.out_point - self.in_point) / self.frame_rate.max(1e-6)).max(0.0)
    }
}

/// 已解析的 Lottie 表达式（源码 + 语法树）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LottieExpression {
    /// 去掉首尾空白后的原始表达式文本。
    source: String,
    /// 解析后的语句序列。
    program: Program,
}

impl LottieExpression {
    /// 解析表达式文本；空串、超限或语法不支持时返回 `None`（调用方回退关键帧）。
    pub(crate) fn parse(source: &str) -> Option<Self> {
        let trimmed = source.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let tokens = tokenize(trimmed)?;
        let program = Parser::new(tokens).parse_program()?;
        Some(Self {
            source: trimmed.to_owned(),
            program,
        })
    }

    /// 原始表达式文本。
    pub(crate) fn source(&self) -> &str {
        &self.source
    }

    /// 在 `frame` 与 `context` 下求值，返回按 `base` 类型归一化后的属性值。
    ///
    /// 任一步骤失败（未知标识符、非有限结果、类型不兼容）返回 `None`，由调用方回退关键帧值。
    pub(crate) fn evaluate(
        &self,
        frame: f32,
        context: &LottieEvalContext,
        base: &LottieValue,
        property: &LottieProperty,
    ) -> Option<LottieValue> {
        if !frame.is_finite() {
            return None;
        }
        let base_value = value_from_lottie(base)?;
        let mut evaluator = Evaluator {
            frame,
            context,
            base: base_value,
            property,
            vars: HashMap::new(),
        };
        let result = evaluator.run(&self.program)?;
        convert_result(result, base)
    }
}

/// 表达式语法树（顶层语句序列）。
#[derive(Clone, Debug, PartialEq)]
struct Program {
    /// 语句列表（非空）。
    statements: Vec<Stmt>,
}

/// 单条语句。
#[derive(Clone, Debug, PartialEq)]
enum Stmt {
    /// `var name = expr`（也接受 `let` / `const`）。
    Let {
        /// 变量名。
        name: String,
        /// 初始值表达式。
        value: Expr,
    },
    /// `name = expr` 重新赋值。
    Assign {
        /// 变量名。
        name: String,
        /// 新值表达式。
        value: Expr,
    },
    /// 表达式语句，其值可作为整段表达式的结果。
    Expr(Expr),
}

/// 一元运算符。
#[derive(Clone, Copy, Debug, PartialEq)]
enum UnaryOp {
    /// 取负。
    Neg,
    /// 取正（原值）。
    Pos,
    /// 逻辑非（返回 1/0）。
    Not,
}

/// 二元运算符。
#[derive(Clone, Copy, Debug, PartialEq)]
enum BinaryOp {
    /// 加（可拼接字符串、可逐分量广播）。
    Add,
    /// 减。
    Sub,
    /// 乘。
    Mul,
    /// 除。
    Div,
    /// 取余。
    Rem,
    /// 幂（`^`）。
    Pow,
    /// 相等。
    Eq,
    /// 不等。
    Ne,
    /// 小于。
    Lt,
    /// 小于等于。
    Le,
    /// 大于。
    Gt,
    /// 大于等于。
    Ge,
    /// 逻辑与（短路）。
    And,
    /// 逻辑或（短路）。
    Or,
}

/// 表达式节点。
#[derive(Clone, Debug, PartialEq)]
enum Expr {
    /// 数值字面量。
    Number(f32),
    /// 字符串字面量。
    Text(String),
    /// 标识符或点路径（`Math.PI`、`thisComp.width`）。
    Ident(String),
    /// 数组字面量。
    Array(Vec<Expr>),
    /// 一元运算。
    Unary {
        /// 运算符。
        op: UnaryOp,
        /// 操作数。
        rhs: Box<Expr>,
    },
    /// 二元运算。
    Binary {
        /// 运算符。
        op: BinaryOp,
        /// 左操作数。
        lhs: Box<Expr>,
        /// 右操作数。
        rhs: Box<Expr>,
    },
    /// 三元条件。
    Conditional {
        /// 条件。
        cond: Box<Expr>,
        /// 条件为真时的结果。
        then: Box<Expr>,
        /// 条件为假时的结果。
        otherwise: Box<Expr>,
    },
    /// 下标访问。
    Index {
        /// 目标（通常为数组）。
        target: Box<Expr>,
        /// 下标。
        index: Box<Expr>,
    },
    /// 函数或方法调用（`name` 可为 `Math.sin` 这类点路径）。
    Call {
        /// 被调用名。
        name: String,
        /// 实参列表。
        args: Vec<Expr>,
    },
}

/// 词法 Token。
#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// 数值。
    Number(f32),
    /// 标识符。
    Ident(String),
    /// 字符串。
    Text(String),
    /// `+`。
    Plus,
    /// `-`。
    Minus,
    /// `*`。
    Star,
    /// `/`。
    Slash,
    /// `%`。
    Percent,
    /// `^`。
    Caret,
    /// `(`。
    LParen,
    /// `)`。
    RParen,
    /// `[`。
    LBracket,
    /// `]`。
    RBracket,
    /// `,`。
    Comma,
    /// `.`。
    Dot,
    /// `;`。
    Semi,
    /// `?`。
    Question,
    /// `:`。
    Colon,
    /// `=`。
    Assign,
    /// `==`。
    Eq,
    /// `!=`。
    Ne,
    /// `<`。
    Lt,
    /// `<=`。
    Le,
    /// `>`。
    Gt,
    /// `>=`。
    Ge,
    /// `&&`。
    AndAnd,
    /// `||`。
    OrOr,
    /// `!`。
    Bang,
}

/// 把源码切分为 Token；遇到未知字符、非法数字或超限返回 `None`。
fn tokenize(source: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = source.chars().collect();
    let len = chars.len();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < len {
        let current = chars[index];
        if current.is_whitespace() {
            index += 1;
            continue;
        }
        // 行注释与块注释直接跳过。
        if current == '/' && chars.get(index + 1) == Some(&'/') {
            index += 2;
            while index < len && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < len && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            if index + 1 >= len {
                return None;
            }
            index += 2;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return None;
        }
        // 数值：整数、小数与科学计数法；前导 `.` 仅在后面跟数字时成立。
        if current.is_ascii_digit()
            || (current == '.' && chars.get(index + 1).is_some_and(char::is_ascii_digit))
        {
            let start = index;
            while index < len && chars[index].is_ascii_digit() {
                index += 1;
            }
            if index < len && chars[index] == '.' {
                index += 1;
                while index < len && chars[index].is_ascii_digit() {
                    index += 1;
                }
            }
            if index < len && (chars[index] == 'e' || chars[index] == 'E') {
                index += 1;
                if index < len && (chars[index] == '+' || chars[index] == '-') {
                    index += 1;
                }
                let exponent_start = index;
                while index < len && chars[index].is_ascii_digit() {
                    index += 1;
                }
                if index == exponent_start {
                    return None;
                }
            }
            let text: String = chars[start..index].iter().collect();
            let number = text.parse::<f32>().ok().filter(|n| n.is_finite())?;
            tokens.push(Token::Number(number));
            continue;
        }
        // 字符串字面量：支持单/双引号与常见转义。
        if current == '\'' || current == '"' {
            let quote = current;
            index += 1;
            let mut text = String::new();
            let mut closed = false;
            while index < len {
                let ch = chars[index];
                index += 1;
                if ch == quote {
                    closed = true;
                    break;
                }
                if ch == '\\' && index < len {
                    let escaped = chars[index];
                    index += 1;
                    text.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '0' => '\0',
                        other => other,
                    });
                } else {
                    text.push(ch);
                }
                if text.len() > 512 {
                    return None;
                }
            }
            if !closed {
                return None;
            }
            tokens.push(Token::Text(text));
            continue;
        }
        // 标识符：ASCII 字母、下划线、美元符开头。
        if current.is_ascii_alphabetic() || current == '_' || current == '$' {
            let start = index;
            index += 1;
            while index < len
                && (chars[index].is_ascii_alphanumeric()
                    || chars[index] == '_'
                    || chars[index] == '$')
            {
                index += 1;
            }
            let name: String = chars[start..index].iter().collect();
            tokens.push(Token::Ident(name));
            continue;
        }
        // 双字符运算符优先。
        let next = chars.get(index + 1).copied();
        let pair = match (current, next) {
            ('=', Some('=')) => Some(Token::Eq),
            ('!', Some('=')) => Some(Token::Ne),
            ('<', Some('=')) => Some(Token::Le),
            ('>', Some('=')) => Some(Token::Ge),
            ('&', Some('&')) => Some(Token::AndAnd),
            ('|', Some('|')) => Some(Token::OrOr),
            _ => None,
        };
        if let Some(token) = pair {
            tokens.push(token);
            index += 2;
            continue;
        }
        let single = match current {
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '(' => Token::LParen,
            ')' => Token::RParen,
            '[' => Token::LBracket,
            ']' => Token::RBracket,
            ',' => Token::Comma,
            '.' => Token::Dot,
            ';' => Token::Semi,
            '?' => Token::Question,
            ':' => Token::Colon,
            '=' => Token::Assign,
            '<' => Token::Lt,
            '>' => Token::Gt,
            '!' => Token::Bang,
            _ => return None,
        };
        tokens.push(single);
        index += 1;
    }
    Some(tokens)
}

/// 递归下降语法解析器。
struct Parser {
    /// 全部 Token。
    tokens: Vec<Token>,
    /// 当前读取位置。
    pos: usize,
    /// 当前递归深度。
    depth: usize,
}

impl Parser {
    /// 创建解析器。
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
        }
    }

    /// 查看当前 Token。
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    /// 查看向前 `offset` 个 Token。
    fn peek_at(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.pos + offset)
    }

    /// 消费当前 Token。
    fn bump(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    /// 若当前 Token 与期望一致则消费。
    fn eat(&mut self, expected: &Token) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// 解析整段语句序列。
    fn parse_program(&mut self) -> Option<Program> {
        let mut statements = Vec::new();
        loop {
            while self.eat(&Token::Semi) {}
            if self.pos >= self.tokens.len() {
                break;
            }
            if statements.len() >= MAX_STATEMENTS {
                return None;
            }
            statements.push(self.parse_statement()?);
            // 分号可选：换行在词法阶段作为空白，语句遇到无法继续表达式的 Token 自然结束。
            self.eat(&Token::Semi);
        }
        if statements.is_empty() {
            return None;
        }
        Some(Program { statements })
    }

    /// 解析单条语句（变量声明、赋值或表达式）。
    fn parse_statement(&mut self) -> Option<Stmt> {
        if let Some(Token::Ident(keyword)) = self.peek() {
            if matches!(keyword.as_str(), "var" | "let" | "const")
                && matches!(self.peek_at(1), Some(Token::Ident(_)))
            {
                self.pos += 1;
                let Some(Token::Ident(name)) = self.bump() else {
                    return None;
                };
                if !self.eat(&Token::Assign) {
                    return None;
                }
                let value = self.parse_expression()?;
                return Some(Stmt::Let { name, value });
            }
            if matches!(self.peek_at(1), Some(Token::Assign)) {
                let Some(Token::Ident(name)) = self.bump() else {
                    return None;
                };
                self.pos += 1;
                let value = self.parse_expression()?;
                return Some(Stmt::Assign { name, value });
            }
        }
        Some(Stmt::Expr(self.parse_expression()?))
    }

    /// 解析表达式（带递归深度保护）。
    fn parse_expression(&mut self) -> Option<Expr> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let result = self.parse_conditional();
        self.depth -= 1;
        result
    }

    /// 解析三元条件表达式（右结合）。
    fn parse_conditional(&mut self) -> Option<Expr> {
        let cond = self.parse_or()?;
        if self.eat(&Token::Question) {
            let then = self.parse_expression()?;
            if !self.eat(&Token::Colon) {
                return None;
            }
            let otherwise = self.parse_conditional()?;
            return Some(Expr::Conditional {
                cond: Box::new(cond),
                then: Box::new(then),
                otherwise: Box::new(otherwise),
            });
        }
        Some(cond)
    }

    /// 解析逻辑或。
    fn parse_or(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_and()?;
        while self.eat(&Token::OrOr) {
            let rhs = self.parse_and()?;
            lhs = Expr::Binary {
                op: BinaryOp::Or,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析逻辑与。
    fn parse_and(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_equality()?;
        while self.eat(&Token::AndAnd) {
            let rhs = self.parse_equality()?;
            lhs = Expr::Binary {
                op: BinaryOp::And,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析相等比较。
    fn parse_equality(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_comparison()?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => BinaryOp::Eq,
                Some(Token::Ne) => BinaryOp::Ne,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_comparison()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析大小比较。
    fn parse_comparison(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => BinaryOp::Lt,
                Some(Token::Le) => BinaryOp::Le,
                Some(Token::Gt) => BinaryOp::Gt,
                Some(Token::Ge) => BinaryOp::Ge,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_additive()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析加减。
    fn parse_additive(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinaryOp::Add,
                Some(Token::Minus) => BinaryOp::Sub,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_multiplicative()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析乘除与取余。
    fn parse_multiplicative(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => BinaryOp::Mul,
                Some(Token::Slash) => BinaryOp::Div,
                Some(Token::Percent) => BinaryOp::Rem,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Some(lhs)
    }

    /// 解析一元运算。
    fn parse_unary(&mut self) -> Option<Expr> {
        if self.eat(&Token::Minus) {
            return Some(Expr::Unary {
                op: UnaryOp::Neg,
                rhs: Box::new(self.parse_unary()?),
            });
        }
        if self.eat(&Token::Plus) {
            return Some(Expr::Unary {
                op: UnaryOp::Pos,
                rhs: Box::new(self.parse_unary()?),
            });
        }
        if self.eat(&Token::Bang) {
            return Some(Expr::Unary {
                op: UnaryOp::Not,
                rhs: Box::new(self.parse_unary()?),
            });
        }
        self.parse_power()
    }

    /// 解析幂（右结合，且一元负号绑定更松：`-2 ^ 2 = -4`）。
    fn parse_power(&mut self) -> Option<Expr> {
        let lhs = self.parse_postfix()?;
        if self.eat(&Token::Caret) {
            let rhs = self.parse_unary()?;
            return Some(Expr::Binary {
                op: BinaryOp::Pow,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            });
        }
        Some(lhs)
    }

    /// 解析后缀：点路径、函数调用与下标访问。
    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat(&Token::Dot) {
                let Some(Token::Ident(member)) = self.bump() else {
                    return None;
                };
                let Expr::Ident(path) = expr else {
                    return None;
                };
                expr = Expr::Ident(format!("{path}.{member}"));
                continue;
            }
            if self.eat(&Token::LParen) {
                let Expr::Ident(name) = expr else {
                    return None;
                };
                let mut args = Vec::new();
                if !self.eat(&Token::RParen) {
                    loop {
                        if args.len() >= MAX_CALL_ARGS {
                            return None;
                        }
                        args.push(self.parse_expression()?);
                        if self.eat(&Token::Comma) {
                            continue;
                        }
                        if !self.eat(&Token::RParen) {
                            return None;
                        }
                        break;
                    }
                }
                expr = Expr::Call { name, args };
                continue;
            }
            if self.eat(&Token::LBracket) {
                let index = self.parse_expression()?;
                if !self.eat(&Token::RBracket) {
                    return None;
                }
                expr = Expr::Index {
                    target: Box::new(expr),
                    index: Box::new(index),
                };
                continue;
            }
            break;
        }
        Some(expr)
    }

    /// 解析基础项：字面量、标识符、括号与数组。
    fn parse_primary(&mut self) -> Option<Expr> {
        match self.bump()? {
            Token::Number(number) => Some(Expr::Number(number)),
            Token::Text(text) => Some(Expr::Text(text)),
            Token::Ident(name) => Some(Expr::Ident(name)),
            Token::LParen => {
                let expr = self.parse_expression()?;
                if !self.eat(&Token::RParen) {
                    return None;
                }
                Some(expr)
            }
            Token::LBracket => {
                let mut items = Vec::new();
                if self.eat(&Token::RBracket) {
                    return Some(Expr::Array(items));
                }
                loop {
                    if items.len() >= MAX_ARRAY_LEN {
                        return None;
                    }
                    items.push(self.parse_expression()?);
                    if self.eat(&Token::Comma) {
                        continue;
                    }
                    if !self.eat(&Token::RBracket) {
                        return None;
                    }
                    break;
                }
                Some(Expr::Array(items))
            }
            _ => None,
        }
    }
}

/// 表达式求值期间的动态值。
#[derive(Clone, Debug, PartialEq)]
enum Value {
    /// 标量。
    Number(f32),
    /// 向量 / 数组。
    Array(Vec<f32>),
    /// 二维点集（`[[x, y], ...]` 字面量或路径的顶点/切线数组）。
    Points(Vec<[f32; 2]>),
    /// 贝塞尔路径（`createPath` 结果或路径属性的 `value`）。
    Path(LottiePathData),
    /// 字符串。
    Text(String),
}

/// 表达式求值器。
struct Evaluator<'a> {
    /// 当前合成帧号。
    frame: f32,
    /// 合成上下文。
    context: &'a LottieEvalContext,
    /// 当前属性的关键帧基准值。
    base: Value,
    /// 当前属性（供 `loopOut` / `valueAtTime` 采样原始关键帧）。
    property: &'a LottieProperty,
    /// 局部变量表。
    vars: HashMap<String, Value>,
}

impl<'a> Evaluator<'a> {
    /// 顺序执行语句，返回最后一条语句的值。
    fn run(&mut self, program: &Program) -> Option<Value> {
        let mut last = Value::Number(0.0);
        for statement in &program.statements {
            match statement {
                Stmt::Let { name, value } => {
                    let evaluated = self.eval(value)?;
                    self.store(name, evaluated.clone())?;
                    last = evaluated;
                }
                Stmt::Assign { name, value } => {
                    let evaluated = self.eval(value)?;
                    self.store(name, evaluated.clone())?;
                    last = evaluated;
                }
                Stmt::Expr(expr) => {
                    last = self.eval(expr)?;
                }
            }
        }
        Some(last)
    }

    /// 写入局部变量表；变量数量超限时失败。
    fn store(&mut self, name: &str, value: Value) -> Option<()> {
        if !self.vars.contains_key(name) && self.vars.len() >= MAX_VARS {
            return None;
        }
        self.vars.insert(name.to_owned(), value);
        Some(())
    }

    /// 对单个表达式节点求值。
    fn eval(&mut self, expr: &Expr) -> Option<Value> {
        match expr {
            Expr::Number(number) => Some(Value::Number(*number)),
            Expr::Text(text) => Some(Value::Text(text.clone())),
            Expr::Ident(name) => self.resolve_ident(name),
            Expr::Array(items) => {
                let mut evaluated = Vec::with_capacity(items.len());
                for item in items {
                    evaluated.push(self.eval(item)?);
                }
                // 全部元素都是二元数组时视为点集（`createPath` 的顶点与切线）。
                if !evaluated.is_empty()
                    && evaluated
                        .iter()
                        .all(|value| matches!(value, Value::Array(pair) if pair.len() == 2))
                {
                    let mut points = Vec::with_capacity(evaluated.len());
                    for value in evaluated {
                        let Value::Array(pair) = value else {
                            return None;
                        };
                        points.push([pair[0], pair[1]]);
                    }
                    return Some(Value::Points(points));
                }
                let mut values = Vec::with_capacity(evaluated.len());
                for value in &evaluated {
                    values.push(as_number(value)?);
                }
                Some(Value::Array(values))
            }
            Expr::Unary { op, rhs } => {
                let value = self.eval(rhs)?;
                apply_unary(*op, value)
            }
            Expr::Binary { op, lhs, rhs } => {
                // 逻辑运算短路，避免未使用分支里的除零或越界产生噪声。
                match op {
                    BinaryOp::And => {
                        let left = self.eval(lhs)?;
                        if !truthy(&left) {
                            return Some(Value::Number(0.0));
                        }
                        let right = self.eval(rhs)?;
                        return Some(Value::Number(if truthy(&right) { 1.0 } else { 0.0 }));
                    }
                    BinaryOp::Or => {
                        let left = self.eval(lhs)?;
                        if truthy(&left) {
                            return Some(Value::Number(1.0));
                        }
                        let right = self.eval(rhs)?;
                        return Some(Value::Number(if truthy(&right) { 1.0 } else { 0.0 }));
                    }
                    _ => {}
                }
                let left = self.eval(lhs)?;
                let right = self.eval(rhs)?;
                apply_binary(*op, left, right)
            }
            Expr::Conditional {
                cond,
                then,
                otherwise,
            } => {
                let condition = self.eval(cond)?;
                if truthy(&condition) {
                    self.eval(then)
                } else {
                    self.eval(otherwise)
                }
            }
            Expr::Index { target, index } => {
                let target = self.eval(target)?;
                let index = as_number(&self.eval(index)?)?;
                if !index.is_finite() {
                    return None;
                }
                let position = index.trunc();
                if position < 0.0 {
                    return None;
                }
                let position = position as usize;
                match target {
                    Value::Array(values) => values.get(position).copied().map(Value::Number),
                    Value::Points(points) => points
                        .get(position)
                        .map(|point| Value::Array(vec![point[0], point[1]])),
                    Value::Number(_) | Value::Text(_) | Value::Path(_) => None,
                }
            }
            Expr::Call { name, args } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(arg)?);
                }
                call_builtin(name, &values, self)
            }
        }
    }

    /// 解析标识符：局部变量优先，其次内置绑定与常量，最后是 `目标.成员` 只读访问。
    fn resolve_ident(&self, name: &str) -> Option<Value> {
        if let Some(value) = self.vars.get(name) {
            return Some(value.clone());
        }
        if let Some(value) = self.builtin_binding(name) {
            return Some(value);
        }
        let (target, member) = name.rsplit_once('.')?;
        let target = self.resolve_ident(target)?;
        member_of(&target, member)
    }

    /// 内置绑定与常量（`time`、`thisComp.*`、`Math.PI`、布尔字面量与 `value`）。
    fn builtin_binding(&self, name: &str) -> Option<Value> {
        let number = match name {
            "time" => self.context.time(self.frame),
            "frame" => self.frame,
            "fps" | "frameRate" => self.context.frame_rate,
            "thisComp.width" => self.context.width,
            "thisComp.height" => self.context.height,
            "thisComp.duration" => self.context.duration(),
            "thisComp.frameDuration" => 1.0 / self.context.frame_rate.max(1e-6),
            "Math.PI" => std::f32::consts::PI,
            "Math.E" => std::f32::consts::E,
            "Math.LN2" => std::f32::consts::LN_2,
            "Math.LN10" => std::f32::consts::LN_10,
            "Math.LOG2E" => std::f32::consts::LOG2_E,
            "Math.LOG10E" => std::f32::consts::LOG10_E,
            "Math.SQRT1_2" => std::f32::consts::FRAC_1_SQRT_2,
            "Math.SQRT2" => std::f32::consts::SQRT_2,
            "true" => 1.0,
            "false" => 0.0,
            "value" => return Some(self.base.clone()),
            _ => return None,
        };
        Some(Value::Number(number))
    }
}

/// 只读成员访问：路径的顶点/切线/闭合标记与数组长度。
fn member_of(value: &Value, member: &str) -> Option<Value> {
    match value {
        Value::Path(path) => match member {
            "vertices" => Some(Value::Points(path.vertices.clone())),
            "inTangents" => Some(Value::Points(path.in_tangents.clone())),
            "outTangents" => Some(Value::Points(path.out_tangents.clone())),
            "isClosed" => Some(Value::Number(if path.closed { 1.0 } else { 0.0 })),
            _ => None,
        },
        Value::Array(values) => match member {
            "length" => Some(Value::Number(values.len() as f32)),
            _ => None,
        },
        Value::Points(points) => match member {
            "length" => Some(Value::Number(points.len() as f32)),
            _ => None,
        },
        Value::Number(_) | Value::Text(_) => None,
    }
}

/// 把 Lottie 属性值转成表达式值。
fn value_from_lottie(value: &LottieValue) -> Option<Value> {
    match value {
        LottieValue::Scalar(number) => Some(Value::Number(*number)),
        LottieValue::Vec(values) => Some(Value::Array(values.clone())),
        LottieValue::Path(path) => Some(Value::Path(path.clone())),
        LottieValue::Text(text) => Some(Value::Text(text.clone())),
    }
}

/// 取标量数值；空数组视为 0，字符串、点集、路径与非有限值失败。
fn as_number(value: &Value) -> Option<f32> {
    match value {
        Value::Number(number) => number.is_finite().then_some(*number),
        Value::Array(values) => match values.first() {
            Some(number) if number.is_finite() => Some(*number),
            Some(_) => None,
            None => Some(0.0),
        },
        Value::Text(_) | Value::Points(_) | Value::Path(_) => None,
    }
}

/// 逻辑真值判断（首个分量为非零、非空字符串/点集/路径为真）。
fn truthy(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.is_finite() && *number != 0.0,
        Value::Array(values) => values
            .first()
            .is_some_and(|number| number.is_finite() && *number != 0.0),
        Value::Points(points) => !points.is_empty(),
        Value::Path(path) => !path.vertices.is_empty(),
        Value::Text(text) => !text.is_empty(),
    }
}

/// 一元运算。
fn apply_unary(op: UnaryOp, value: Value) -> Option<Value> {
    match op {
        UnaryOp::Not => Some(Value::Number(if truthy(&value) { 0.0 } else { 1.0 })),
        UnaryOp::Neg => match value {
            Value::Number(number) => Some(Value::Number(-number)),
            Value::Array(values) => Some(Value::Array(
                values.into_iter().map(|number| -number).collect(),
            )),
            Value::Text(_) | Value::Points(_) | Value::Path(_) => None,
        },
        UnaryOp::Pos => match value {
            Value::Number(_) | Value::Array(_) => Some(value),
            Value::Text(_) | Value::Points(_) | Value::Path(_) => None,
        },
    }
}

/// 逐分量二元运算，支持标量与数组互相广播；文本、点集与路径不参与算术。
fn map_binary(lhs: &Value, rhs: &Value, op: impl Fn(f32, f32) -> f32) -> Option<Value> {
    match (lhs, rhs) {
        (Value::Number(a), Value::Number(b)) => Some(Value::Number(op(*a, *b))),
        (Value::Array(a), Value::Array(b)) => {
            let len = a.len().max(b.len());
            let mut out = Vec::with_capacity(len);
            for index in 0..len {
                let x = a.get(index).copied().unwrap_or(0.0);
                let y = b.get(index).copied().unwrap_or(0.0);
                out.push(op(x, y));
            }
            Some(Value::Array(out))
        }
        (Value::Array(a), Value::Number(b)) => {
            Some(Value::Array(a.iter().map(|x| op(*x, *b)).collect()))
        }
        (Value::Number(a), Value::Array(b)) => {
            Some(Value::Array(b.iter().map(|y| op(*a, *y)).collect()))
        }
        (Value::Text(_), _)
        | (_, Value::Text(_))
        | (Value::Points(_), _)
        | (_, Value::Points(_))
        | (Value::Path(_), _)
        | (_, Value::Path(_)) => None,
    }
}

/// 二元运算。
fn apply_binary(op: BinaryOp, lhs: Value, rhs: Value) -> Option<Value> {
    match op {
        BinaryOp::Add => {
            if matches!(lhs, Value::Text(_)) || matches!(rhs, Value::Text(_)) {
                return Some(Value::Text(format!(
                    "{}{}",
                    stringify(&lhs),
                    stringify(&rhs)
                )));
            }
            map_binary(&lhs, &rhs, |a, b| a + b)
        }
        BinaryOp::Sub => map_binary(&lhs, &rhs, |a, b| a - b),
        BinaryOp::Mul => map_binary(&lhs, &rhs, |a, b| a * b),
        BinaryOp::Div => map_binary(&lhs, &rhs, |a, b| a / b),
        BinaryOp::Rem => map_binary(&lhs, &rhs, |a, b| a % b),
        BinaryOp::Pow => map_binary(&lhs, &rhs, |a, b| a.powf(b)),
        BinaryOp::Eq => Some(Value::Number(if values_equal(&lhs, &rhs) {
            1.0
        } else {
            0.0
        })),
        BinaryOp::Ne => Some(Value::Number(if values_equal(&lhs, &rhs) {
            0.0
        } else {
            1.0
        })),
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
            let a = as_number(&lhs)?;
            let b = as_number(&rhs)?;
            let result = match op {
                BinaryOp::Lt => a < b,
                BinaryOp::Le => a <= b,
                BinaryOp::Gt => a > b,
                BinaryOp::Ge => a >= b,
                _ => false,
            };
            Some(Value::Number(if result { 1.0 } else { 0.0 }))
        }
        BinaryOp::And | BinaryOp::Or => None,
    }
}

/// 相等比较：数组逐分量比较，点集与路径按值比较，跨类型为假。
fn values_equal(lhs: &Value, rhs: &Value) -> bool {
    match (lhs, rhs) {
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
        }
        (Value::Points(a), Value::Points(b)) => a == b,
        (Value::Path(a), Value::Path(b)) => a == b,
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Number(_), _)
        | (Value::Array(_), _)
        | (Value::Points(_), _)
        | (Value::Path(_), _)
        | (Value::Text(_), _) => false,
    }
}

/// 数值转文本（整数不留小数点，小数最多保留 4 位并去尾零）。
fn format_number(number: f32) -> String {
    if !number.is_finite() {
        return "0".to_owned();
    }
    if number.fract() == 0.0 && number.abs() < 1e15 {
        return format!("{}", number as i64);
    }
    let mut text = format!("{number:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

/// 把表达式值转为字符串（字符串拼接用）。
fn stringify(value: &Value) -> String {
    match value {
        Value::Number(number) => format_number(*number),
        Value::Array(values) => values
            .iter()
            .map(|number| format_number(*number))
            .collect::<Vec<_>>()
            .join(","),
        Value::Points(points) => points
            .iter()
            .flat_map(|point| [point[0], point[1]])
            .map(|number| format_number(number))
            .collect::<Vec<_>>()
            .join(","),
        Value::Path(_) => "[object Shape]".to_owned(),
        Value::Text(text) => text.clone(),
    }
}

/// 调用内建函数。
fn call_builtin(name: &str, args: &[Value], evaluator: &Evaluator<'_>) -> Option<Value> {
    if args.len() > MAX_CALL_ARGS {
        return None;
    }
    if let Some(function) = name.strip_prefix("Math.") {
        return call_math(function, args);
    }
    match name {
        "clamp" => {
            if args.len() != 3 {
                return None;
            }
            let value = as_number(&args[0])?;
            let limit_a = as_number(&args[1])?;
            let limit_b = as_number(&args[2])?;
            let lower = limit_a.min(limit_b);
            let upper = limit_a.max(limit_b);
            Some(Value::Number(value.clamp(lower, upper)))
        }
        "linear" => interpolate_args(args, false),
        "ease" => interpolate_args(args, true),
        "degreesToRadians" | "degToRad" => {
            if args.len() != 1 {
                return None;
            }
            let value = as_number(&args[0])?.to_radians();
            value.is_finite().then_some(Value::Number(value))
        }
        "radiansToDegrees" | "radToDeg" => {
            if args.len() != 1 {
                return None;
            }
            let value = as_number(&args[0])?.to_degrees();
            value.is_finite().then_some(Value::Number(value))
        }
        "createPath" => create_path(args),
        "wiggle" => wiggle(args, evaluator),
        "loopOut" => loop_out(args, evaluator),
        "valueAtTime" => {
            if args.len() != 1 {
                return None;
            }
            let seconds = as_number(&args[0])?;
            if !seconds.is_finite() {
                return None;
            }
            let raw = evaluator
                .property
                .sample_keyframes(seconds * evaluator.context.frame_rate.max(1e-6));
            value_from_lottie(&raw)
        }
        _ => None,
    }
}

/// 调用 `Math.*` 数值函数。
fn call_math(name: &str, args: &[Value]) -> Option<Value> {
    let numbers = args.iter().map(as_number).collect::<Option<Vec<f32>>>()?;
    match name {
        "sin" => unary_math(&numbers, f32::sin),
        "cos" => unary_math(&numbers, f32::cos),
        "tan" => unary_math(&numbers, f32::tan),
        "asin" => unary_math(&numbers, f32::asin),
        "acos" => unary_math(&numbers, f32::acos),
        "atan" => unary_math(&numbers, f32::atan),
        "abs" => unary_math(&numbers, f32::abs),
        "ceil" => unary_math(&numbers, f32::ceil),
        "floor" => unary_math(&numbers, f32::floor),
        "round" => unary_math(&numbers, f32::round),
        "sqrt" => unary_math(&numbers, f32::sqrt),
        "exp" => unary_math(&numbers, f32::exp),
        "log" => unary_math(&numbers, f32::ln),
        "log10" => unary_math(&numbers, f32::log10),
        "log2" => unary_math(&numbers, f32::log2),
        "sign" => unary_math(
            &numbers,
            |value| {
                if value == 0.0 { 0.0 } else { value.signum() }
            },
        ),
        "atan2" => {
            if numbers.len() != 2 {
                return None;
            }
            let value = numbers[0].atan2(numbers[1]);
            value.is_finite().then_some(Value::Number(value))
        }
        "pow" => {
            if numbers.len() != 2 {
                return None;
            }
            let value = numbers[0].powf(numbers[1]);
            value.is_finite().then_some(Value::Number(value))
        }
        "min" => {
            if numbers.is_empty() {
                return None;
            }
            let value = numbers.iter().copied().fold(f32::INFINITY, f32::min);
            value.is_finite().then_some(Value::Number(value))
        }
        "max" => {
            if numbers.is_empty() {
                return None;
            }
            let value = numbers.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            value.is_finite().then_some(Value::Number(value))
        }
        _ => None,
    }
}

/// 单参数数学函数调用（结果非有限时失败）。
fn unary_math(numbers: &[f32], function: impl Fn(f32) -> f32) -> Option<Value> {
    if numbers.len() != 1 {
        return None;
    }
    let value = function(numbers[0]);
    value.is_finite().then_some(Value::Number(value))
}

/// 解析 `linear(t, t0, t1, v0, v1)` 与 `ease(t, t0, t1, v0, v1)`（后者用 smoothstep）。
fn interpolate_args(args: &[Value], smooth: bool) -> Option<Value> {
    if args.len() != 5 {
        return None;
    }
    let t = as_number(&args[0])?;
    let t0 = as_number(&args[1])?;
    let t1 = as_number(&args[2])?;
    let factor = if (t1 - t0).abs() < 1e-9 {
        if t < t0 { 0.0 } else { 1.0 }
    } else {
        ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
    };
    let factor = if smooth {
        factor * factor * (3.0 - 2.0 * factor)
    } else {
        factor
    };
    lerp_values(&args[3], &args[4], factor)
}

/// 两个表达式值按比例插值（标量与数组可互相广播）。
fn lerp_values(a: &Value, b: &Value, factor: f32) -> Option<Value> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => Some(Value::Number(x + (y - x) * factor)),
        (Value::Array(x), Value::Array(y)) => {
            let len = x.len().max(y.len());
            let mut out = Vec::with_capacity(len);
            for index in 0..len {
                let from = x.get(index).copied().unwrap_or(0.0);
                let to = y.get(index).copied().unwrap_or(0.0);
                out.push(from + (to - from) * factor);
            }
            Some(Value::Array(out))
        }
        (Value::Number(x), Value::Array(y)) => Some(Value::Array(
            y.iter().map(|to| x + (to - x) * factor).collect(),
        )),
        (Value::Array(x), Value::Number(y)) => Some(Value::Array(
            x.iter().map(|from| from + (y - from) * factor).collect(),
        )),
        (Value::Text(_), _)
        | (_, Value::Text(_))
        | (Value::Points(_), _)
        | (_, Value::Points(_))
        | (Value::Path(_), _)
        | (_, Value::Path(_)) => None,
    }
}

/// 把表达式值解析为二维点集（点集值或空数组）；其他类型失败。
fn as_points(value: &Value) -> Option<Vec<[f32; 2]>> {
    match value {
        Value::Points(points) => Some(points.clone()),
        Value::Array(values) if values.is_empty() => Some(Vec::new()),
        Value::Number(_) | Value::Array(_) | Value::Path(_) | Value::Text(_) => None,
    }
}

/// 校验路径顶点与切线数量一致且全部分量有限。
fn valid_path(path: &LottiePathData) -> bool {
    let len = path.vertices.len();
    len == path.in_tangents.len()
        && len == path.out_tangents.len()
        && path
            .vertices
            .iter()
            .chain(path.in_tangents.iter())
            .chain(path.out_tangents.iter())
            .all(|point| point[0].is_finite() && point[1].is_finite())
}

/// `createPath(vertices, inTangents?, outTangents?, isClosed?)`：构造贝塞尔路径。
///
/// 切线缺省为零偏移；给了切线则长度必须与顶点数一致；`isClosed` 按真值判断。
fn create_path(args: &[Value]) -> Option<Value> {
    if args.is_empty() || args.len() > 4 {
        return None;
    }
    let vertices = as_points(&args[0])?;
    let in_tangents = match args.get(1) {
        Some(value) => as_points(value)?,
        None => vec![[0.0, 0.0]; vertices.len()],
    };
    let out_tangents = match args.get(2) {
        Some(value) => as_points(value)?,
        None => vec![[0.0, 0.0]; vertices.len()],
    };
    if in_tangents.len() != vertices.len() || out_tangents.len() != vertices.len() {
        return None;
    }
    let path = LottiePathData {
        vertices,
        in_tangents,
        out_tangents,
        closed: args.get(3).is_some_and(truthy),
    };
    valid_path(&path).then_some(Value::Path(path))
}

/// 确定性整数哈希到 `0..=1`，用于 `wiggle` 噪声。
fn hash01(mut seed: u32) -> f32 {
    seed ^= seed >> 16;
    seed = seed.wrapping_mul(0x7FEB_352D);
    seed ^= seed >> 15;
    seed = seed.wrapping_mul(0x846C_A68B);
    seed ^= seed >> 16;
    (seed >> 8) as f32 / 16_777_215.0
}

/// 一维平滑值噪声（输出 `-1..=1`），相同时间与种子结果确定。
fn smooth_noise(time: f32, seed: u32) -> f32 {
    if !time.is_finite() {
        return 0.0;
    }
    let clamped = time.clamp(-1.0e7, 1.0e7);
    let cell = clamped.floor();
    let fraction = clamped - cell;
    let index = cell as i32;
    let a = hash01(seed ^ (index as u32).wrapping_mul(0x9E37_79B1));
    let b = hash01(seed ^ (index.wrapping_add(1) as u32).wrapping_mul(0x9E37_79B1));
    let smooth = fraction * fraction * (3.0 - 2.0 * fraction);
    (a + (b - a) * smooth) * 2.0 - 1.0
}

/// `wiggle(freq, amp, octaves = 1, amp_mult = 0.5, t = time)`：确定性分形噪声抖动。
fn wiggle(args: &[Value], evaluator: &Evaluator<'_>) -> Option<Value> {
    if args.len() < 2 {
        return None;
    }
    let frequency = as_number(&args[0])?;
    let amplitude = as_number(&args[1])?;
    let octaves = match args.get(2) {
        Some(value) => as_number(value)?.floor().clamp(1.0, 8.0) as usize,
        None => 1,
    };
    let amplitude_multiplier = match args.get(3) {
        Some(value) => as_number(value)?.clamp(0.0, 1.0),
        None => 0.5,
    };
    let time = match args.get(4) {
        Some(value) => as_number(value)?,
        None => evaluator.context.time(evaluator.frame),
    };
    if !frequency.is_finite() || !amplitude.is_finite() || !time.is_finite() {
        return None;
    }
    let dimensions = match &evaluator.base {
        Value::Array(values) if !values.is_empty() => values.len(),
        Value::Array(_) | Value::Number(_) => 1,
        Value::Text(_) | Value::Points(_) | Value::Path(_) => return None,
    };
    let mut components = Vec::with_capacity(dimensions);
    for dimension in 0..dimensions {
        let mut sum = 0.0_f32;
        let mut weight = 1.0_f32;
        let mut total_weight = 0.0_f32;
        for octave in 0..octaves {
            let seed = 0x5F35_6495u32
                ^ (dimension as u32).wrapping_mul(0x85EB_CA6B)
                ^ (octave as u32).wrapping_mul(0xC2B2_AE35);
            let sample = smooth_noise(time * frequency * (1u32 << octave) as f32, seed);
            sum += weight * sample;
            total_weight += weight;
            weight *= amplitude_multiplier;
        }
        components.push(amplitude * sum / total_weight.max(1e-6));
    }
    if matches!(evaluator.base, Value::Number(_)) {
        components.first().copied().map(Value::Number)
    } else {
        Some(Value::Array(components))
    }
}

/// 取关键帧值的小工具：失败时返回 `None`（由调用方回退）。
fn loop_raw(evaluator: &Evaluator<'_>, frame: f32) -> Option<Value> {
    value_from_lottie(&evaluator.property.sample_keyframes(frame))
}

/// `loopOut(type = "cycle", numKeyframes = 0)`：在末关键帧之后循环已有动画。
fn loop_out(args: &[Value], evaluator: &Evaluator<'_>) -> Option<Value> {
    let kind = match args.first() {
        Some(Value::Text(text)) => text.to_ascii_lowercase(),
        Some(_) => return None,
        None => "cycle".to_owned(),
    };
    let num_keyframes = match args.get(1) {
        Some(value) => as_number(value)?.max(0.0).trunc() as usize,
        None => 0,
    };
    let keys = evaluator.property.keyframes();
    if keys.len() < 2 {
        return Some(evaluator.base.clone());
    }
    let last_time = keys[keys.len() - 1].time;
    if evaluator.frame <= last_time {
        return Some(evaluator.base.clone());
    }
    let start_index = if num_keyframes == 0 {
        0
    } else {
        keys.len().saturating_sub(num_keyframes + 1)
    };
    let segment_start = keys[start_index].time;
    let span = last_time - segment_start;
    if span <= 0.0 {
        return Some(evaluator.base.clone());
    }
    match kind.as_str() {
        "cycle" => {
            let phase = (evaluator.frame - last_time).rem_euclid(span);
            loop_raw(evaluator, segment_start + phase)
        }
        "pingpong" | "ping_pong" => {
            let period = span * 2.0;
            let elapsed = (evaluator.frame - last_time).rem_euclid(period);
            let local = if elapsed <= span {
                segment_start + elapsed
            } else {
                segment_start + (period - elapsed)
            };
            loop_raw(evaluator, local)
        }
        "offset" => {
            let phase = (evaluator.frame - last_time).rem_euclid(span);
            let base = loop_raw(evaluator, segment_start + phase)?;
            let last_value = loop_raw(evaluator, last_time)?;
            let start_value = loop_raw(evaluator, segment_start)?;
            let delta = map_binary(&last_value, &start_value, |a, b| a - b)?;
            let cycles = ((evaluator.frame - last_time) / span).floor() + 1.0;
            let offset = map_binary(&delta, &Value::Number(cycles), |a, b| a * b)?;
            map_binary(&base, &offset, |a, b| a + b)
        }
        _ => None,
    }
}

/// 把表达式结果归一化回属性原本的类型；类型不兼容或含非有限分量时返回 `None`。
fn convert_result(result: Value, base: &LottieValue) -> Option<LottieValue> {
    match base {
        LottieValue::Scalar(_) => match result {
            Value::Number(number) => number.is_finite().then_some(LottieValue::Scalar(number)),
            Value::Array(values) => values
                .first()
                .copied()
                .filter(|number| number.is_finite())
                .map(LottieValue::Scalar),
            Value::Text(_) | Value::Points(_) | Value::Path(_) => None,
        },
        LottieValue::Vec(base_values) => {
            let components = match result {
                Value::Number(number) => {
                    if !number.is_finite() {
                        return None;
                    }
                    // 多维属性返回单个数值时广播到所有分量（例如缩放 `[s, s]`）。
                    vec![number; base_values.len().max(1)]
                }
                Value::Array(values) => {
                    if values.iter().any(|number| !number.is_finite()) {
                        return None;
                    }
                    values
                }
                Value::Text(_) | Value::Points(_) | Value::Path(_) => return None,
            };
            let len = components.len().max(base_values.len());
            let mut out = Vec::with_capacity(len);
            for index in 0..len {
                match components.get(index) {
                    Some(value) => out.push(*value),
                    // 分量不足时沿用关键帧分量（保留颜色 alpha 等缺失维度）。
                    None => out.push(base_values.get(index).copied().unwrap_or(0.0)),
                }
            }
            Some(LottieValue::Vec(out))
        }
        LottieValue::Text(_) => match result {
            Value::Text(text) => Some(LottieValue::Text(text)),
            Value::Number(number) if number.is_finite() => {
                Some(LottieValue::Text(format_number(number)))
            }
            Value::Number(_) | Value::Array(_) | Value::Points(_) | Value::Path(_) => None,
        },
        LottieValue::Path(_) => match result {
            Value::Path(path) if valid_path(&path) => Some(LottieValue::Path(path)),
            Value::Number(_)
            | Value::Array(_)
            | Value::Text(_)
            | Value::Points(_)
            | Value::Path(_) => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lottie::model::parse_property;

    /// 用 `{a:0, k:<base>, x:<expression>}` 构造带表达式的属性。
    fn property_with_expression(base: &str, expression: &str) -> LottieProperty {
        let source = format!(
            r#"{{"a":0,"k":{base},"x":{}}}"#,
            serde_json::to_string(expression).unwrap()
        );
        let value: serde_json::Value = serde_json::from_str(&source).unwrap();
        parse_property(&value).unwrap()
    }

    /// 以默认 60fps 上下文采样属性。
    fn sample_at(property: &LottieProperty, frame: f32) -> LottieValue {
        property.sample_with_context(frame, &LottieEvalContext::new(60.0))
    }

    #[test]
    fn arithmetic_precedence_and_unary() {
        let property = property_with_expression("0", "1 + 2 * 3");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(7.0));
        let property = property_with_expression("0", "(1 + 2) * 3");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(9.0));
        let property = property_with_expression("0", "-2 ^ 2");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(-4.0));
        let property = property_with_expression("0", "2 ^ 3 ^ 2");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(512.0));
        let property = property_with_expression("0", "10 % 4 + 1");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(3.0));
    }

    #[test]
    fn time_value_and_vector_arithmetic() {
        let property = property_with_expression("[10, 20]", "value + [time * 10, -time * 5]");
        let context = LottieEvalContext::new(30.0);
        // 帧 30 @ 30fps → time = 1s。
        assert_eq!(
            property.sample_with_context(30.0, &context),
            LottieValue::Vec(vec![20.0, 15.0])
        );
        let property = property_with_expression("[5, 7]", "[value[0] * 2, value[1]]");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Vec(vec![10.0, 7.0]));
        let property = property_with_expression("[1, 2, 3]", "[5]");
        assert_eq!(
            sample_at(&property, 0.0),
            LottieValue::Vec(vec![5.0, 2.0, 3.0])
        );
        // 标量结果广播到多维属性。
        let property = property_with_expression("[100, 200]", "time + 50");
        assert_eq!(
            sample_at(&property, 60.0),
            LottieValue::Vec(vec![51.0, 51.0])
        );
    }

    #[test]
    fn conditional_logic_and_math_functions() {
        let property = property_with_expression("0", "time > 1 ? 100 : 0");
        assert_eq!(sample_at(&property, 30.0), LottieValue::Scalar(0.0));
        assert_eq!(sample_at(&property, 90.0), LottieValue::Scalar(100.0));
        let property = property_with_expression("0", "time > 0 && time < 2 ? 1 : 0");
        assert_eq!(sample_at(&property, 30.0), LottieValue::Scalar(1.0));
        let property = property_with_expression("0", "Math.sin(time * Math.PI / 2) * 100");
        assert_eq!(sample_at(&property, 60.0), LottieValue::Scalar(100.0));
        let property = property_with_expression("0", "Math.max(1, 5, 3) + Math.floor(2.9)");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(7.0));
        let property = property_with_expression("0", "Math.PI > 3.14 ? 1 : 0");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(1.0));
    }

    #[test]
    fn interpolation_and_clamp_helpers() {
        let property = property_with_expression("0", "linear(time, 0, 2, 0, 10)");
        assert_eq!(sample_at(&property, 60.0), LottieValue::Scalar(5.0));
        let property = property_with_expression("0", "clamp(time, 0, 1)");
        assert_eq!(sample_at(&property, 120.0), LottieValue::Scalar(1.0));
        let property = property_with_expression("0", "ease(time, 0, 1, 0, 10)");
        assert_eq!(sample_at(&property, 30.0), LottieValue::Scalar(5.0));
        let property = property_with_expression("0", "degreesToRadians(180)");
        assert_eq!(
            sample_at(&property, 0.0),
            LottieValue::Scalar(std::f32::consts::PI)
        );
        let property = property_with_expression("[0, 0]", "linear(time, 0, 1, [0, 10], [10, 20])");
        assert_eq!(
            sample_at(&property, 30.0),
            LottieValue::Vec(vec![5.0, 15.0])
        );
    }

    #[test]
    fn variables_and_reassignment() {
        let property = property_with_expression("0", "var x = time * 10; x = x + 5; x");
        assert_eq!(sample_at(&property, 6.0), LottieValue::Scalar(6.0));
        let property = property_with_expression("0", "var a = 2\nvar b = 3\na * b");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(6.0));
    }

    #[test]
    fn composition_context_bindings() {
        let property = property_with_expression("0", "thisComp.width / 2");
        let context = LottieEvalContext {
            frame_rate: 30.0,
            width: 320.0,
            height: 180.0,
            in_point: 0.0,
            out_point: 120.0,
        };
        assert_eq!(
            property.sample_with_context(0.0, &context),
            LottieValue::Scalar(160.0)
        );
        let property = property_with_expression("0", "thisComp.duration + thisComp.frameDuration");
        assert_eq!(
            property.sample_with_context(0.0, &context),
            LottieValue::Scalar(4.0 + 1.0 / 30.0)
        );
        let property = property_with_expression("0", "frame / fps");
        assert_eq!(sample_at(&property, 30.0), LottieValue::Scalar(0.5));
    }

    #[test]
    fn text_concat_and_number_formatting() {
        let property =
            property_with_expression(r#""Score""#, r#"'Score: ' + Math.round(time * 10)"#);
        assert_eq!(
            sample_at(&property, 12.0),
            LottieValue::Text("Score: 2".to_owned())
        );
    }

    #[test]
    fn wiggle_is_deterministic_and_bounded() {
        let property = property_with_expression("0", "wiggle(2, 10)");
        let first = sample_at(&property, 0.0);
        let second = sample_at(&property, 0.0);
        assert_eq!(first, second);
        let later = sample_at(&property, 15.0);
        assert_ne!(first, later, "不同时间应产生不同抖动");
        let LottieValue::Scalar(value) = later else {
            panic!("标量属性应返回标量");
        };
        assert!(value.abs() <= 10.001, "wiggle 应受幅度限制：{value}");
        let property = property_with_expression("[0, 0]", "wiggle(2, 10, 3)");
        let LottieValue::Vec(values) = sample_at(&property, 7.0) else {
            panic!("向量属性应返回向量");
        };
        assert_eq!(values.len(), 2);
        assert!(values.iter().all(|value| value.abs() <= 10.001));
    }

    /// 构造 0→100 线性关键帧（0..10 帧）并附带表达式。
    fn looping_property(expression: &str) -> LottieProperty {
        let source = format!(
            r#"{{"a":1,"k":[{{"t":0,"s":[0]}},{{"t":10,"s":[100]}}],"x":{}}}"#,
            serde_json::to_string(expression).unwrap()
        );
        let value: serde_json::Value = serde_json::from_str(&source).unwrap();
        parse_property(&value).unwrap()
    }

    /// 断言单分量向量与期望值近似相等（缓动反解存在 1e-5 级误差）。
    fn assert_vec_scalar(actual: LottieValue, expected: f32) {
        let LottieValue::Vec(values) = actual else {
            panic!("应为向量，实际 {actual:?}");
        };
        assert_eq!(values.len(), 1);
        assert!(
            (values[0] - expected).abs() < 1e-3,
            "期望 {expected}，实际 {}",
            values[0]
        );
    }

    #[test]
    fn loop_out_cycle_pingpong_and_offset() {
        let cycle = looping_property("loopOut()");
        assert_vec_scalar(sample_at(&cycle, 5.0), 50.0);
        assert_vec_scalar(sample_at(&cycle, 15.0), 50.0);
        assert_vec_scalar(sample_at(&cycle, 20.0), 0.0);

        let pingpong = looping_property(r#"loopOut("pingpong")"#);
        assert_vec_scalar(sample_at(&pingpong, 15.0), 50.0);
        assert_vec_scalar(sample_at(&pingpong, 24.0), 60.0);

        let offset = looping_property(r#"loopOut("offset")"#);
        assert_vec_scalar(sample_at(&offset, 15.0), 150.0);
        assert_vec_scalar(sample_at(&offset, 25.0), 250.0);
    }

    #[test]
    fn loop_out_with_trailing_keyframes_and_value_at_time() {
        let source = r#"{
            "a":1,
            "k":[{"t":0,"s":[0]},{"t":5,"s":[50]},{"t":10,"s":[100]}],
            "x":"loopOut('cycle', 1)"
        }"#;
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        let property = parse_property(&value).unwrap();
        // 只循环最后一段（5..10），帧 15 回到该段起点值 50。
        assert_vec_scalar(sample_at(&property, 15.0), 50.0);
        // 帧 12.5 处于该段中点附近。
        assert_vec_scalar(sample_at(&property, 12.5), 75.0);

        let source = r#"{
            "a":1,
            "k":[{"t":0,"s":[0]},{"t":10,"s":[100]}],
            "x":"valueAtTime(time - 0.5)"
        }"#;
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        let property = parse_property(&value).unwrap();
        let context = LottieEvalContext::new(10.0);
        // 帧 10 @ 10fps → time = 1s；valueAtTime(0.5) 采样帧 5 → 50。
        assert_vec_scalar(property.sample_with_context(10.0, &context), 50.0);
    }

    #[test]
    fn unsupported_or_invalid_expressions_fall_back() {
        // 未知标识符：保留关键帧值。
        let property = property_with_expression("42", "unknown + 1");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(42.0));
        // 非有限结果：回退关键帧值。
        let property = property_with_expression("7", "1 / 0");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(7.0));
        let property = property_with_expression("7", "Math.sqrt(-1)");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(7.0));
        // 语法错误：解析阶段丢弃表达式。
        let source = r#"{"a":0,"k":3,"x":"1 +"}"#;
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        let property = parse_property(&value).unwrap();
        assert_eq!(property.expression(), None);
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(3.0));
        // 路径属性表达式类型不兼容（路径不可做算术）：回退关键帧路径。
        let source = r#"{
            "a":0,
            "k":{"v":[[0,0],[10,0],[10,10]],"i":[[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0]],"c":true},
            "x":"value + 10"
        }"#;
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        let property = parse_property(&value).unwrap();
        let sampled = sample_at(&property, 0.0);
        let LottieValue::Path(path) = sampled else {
            panic!("应回退到关键帧路径");
        };
        assert_eq!(path.vertices, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
        assert!(path.closed);
    }

    #[test]
    fn create_path_builds_vertices_tangents_and_closed_flag() {
        let base = r#"{"v":[[0,0]],"i":[[0,0]],"o":[[0,0]],"c":false}"#;
        let property = property_with_expression(
            base,
            "createPath([[0, 0], [10, 0], [10, 10]], \
             [[0, 0], [-2, 0], [0, -2]], \
             [[2, 0], [0, 2], [0, 0]], true)",
        );
        let LottieValue::Path(path) = sample_at(&property, 0.0) else {
            panic!("createPath 应返回路径");
        };
        assert_eq!(path.vertices, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
        assert_eq!(path.in_tangents, vec![[0.0, 0.0], [-2.0, 0.0], [0.0, -2.0]]);
        assert_eq!(path.out_tangents, vec![[2.0, 0.0], [0.0, 2.0], [0.0, 0.0]]);
        assert!(path.closed);
        // 省略切线与闭合参数：零切线、开放路径。
        let property = property_with_expression(base, "createPath([[1, 2], [3, 4]])");
        let LottieValue::Path(path) = sample_at(&property, 0.0) else {
            panic!("createPath 应返回路径");
        };
        assert_eq!(path.vertices, vec![[1.0, 2.0], [3.0, 4.0]]);
        assert_eq!(path.in_tangents, vec![[0.0, 0.0]; 2]);
        assert_eq!(path.out_tangents, vec![[0.0, 0.0]; 2]);
        assert!(!path.closed);
    }

    #[test]
    fn path_expressions_read_base_value_members() {
        let base =
            r#"{"v":[[5, 6], [20, 30]],"i":[[0, 0], [-1, 0]],"o":[[1, 0], [0, 0]],"c":true}"#;
        let property = property_with_expression(
            base,
            "var v = value.vertices; \
             createPath([[v[0][0] + time * 10, v[0][1]], [v[1][0], v[1][1] + 5]], \
                        value.inTangents, value.outTangents, value.isClosed)",
        );
        let LottieValue::Path(path) = sample_at(&property, 12.0) else {
            panic!("路径表达式应返回路径");
        };
        // 帧 12 @ 60fps → time = 0.2s，首顶点 x = 5 + 2。
        assert_eq!(path.vertices, vec![[7.0, 6.0], [20.0, 35.0]]);
        assert_eq!(path.in_tangents, vec![[0.0, 0.0], [-1.0, 0.0]]);
        assert_eq!(path.out_tangents, vec![[1.0, 0.0], [0.0, 0.0]]);
        assert!(path.closed);
    }

    #[test]
    fn nested_point_arrays_support_indexing_and_length() {
        let property = property_with_expression(
            "0",
            "var pts = [[1, 2], [3, 4]]; pts[1][0] + pts.length * 10",
        );
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(23.0));
        let property = property_with_expression("0", "var pts = [[1, 2], [3, 4]]; pts[0][1]");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(2.0));
    }

    #[test]
    fn invalid_create_path_falls_back_to_keyframes() {
        let base = r#"{"v":[[0, 0], [4, 0]],"i":[[0, 0], [0, 0]],"o":[[0, 0], [0, 0]],"c":false}"#;
        // 切线数量与顶点数不一致。
        let property = property_with_expression(base, "createPath([[0, 0], [10, 0]], [[0, 0]])");
        let LottieValue::Path(path) = sample_at(&property, 0.0) else {
            panic!("应回退到关键帧路径");
        };
        assert_eq!(path.vertices, vec![[0.0, 0.0], [4.0, 0.0]]);
        // 非点集参数。
        let property = property_with_expression(base, "createPath(1 + 2)");
        let LottieValue::Path(path) = sample_at(&property, 0.0) else {
            panic!("应回退到关键帧路径");
        };
        assert_eq!(path.vertices.len(), 2);
    }

    #[test]
    fn parser_limits_and_comments() {
        // 注释被跳过。
        let property = property_with_expression("0", "1 + /* 注释 */ 2 // 行注释\n+ 3");
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(6.0));
        // 超长表达式与超深嵌套解析失败并回退。
        let long = format!("1{}", " + 1".repeat(1024));
        let property = property_with_expression("9", &long);
        assert_eq!(property.expression(), None);
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(9.0));
        let deep = format!("{}1{}", "(".repeat(80), ")".repeat(80));
        let property = property_with_expression("9", &deep);
        assert_eq!(property.expression(), None);
        assert_eq!(sample_at(&property, 0.0), LottieValue::Scalar(9.0));
    }
}
