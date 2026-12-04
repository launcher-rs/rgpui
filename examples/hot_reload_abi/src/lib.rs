//! `hot_reload` 示例的进程间 ABI：一个固定大小的 POD 帧。
//!
//! 这一层刻意不依赖 `rgpui`、`serde` 或任何运行时。热模块与宿主只能通过
//! 这里定义的 `#[repr(C)]` 字节布局交换数据，因此热模块可以独立、极快地
//! 重新编译，而不会把整个 UI 框架重新链接进动态库。
//!
//! 修改帧的字段含义时必须递增 `HOT_SCHEMA`；宿主会拒绝不匹配的帧，
//! 并继续显示上一代成功加载的界面。

/// 动态库导出符号使用的 ABI 版本。宿主与热模块必须一致。
pub const HOT_ABI_VERSION: u32 = 1;

/// 帧内容的 schema。字段名不变、语义变化时递增。
pub const HOT_SCHEMA: u32 = 1;

/// 导出函数返回 `HOT_OK` 表示成功。
pub const HOT_OK: i32 = 0;
/// `out` 指针为空。
pub const HOT_ERR_NULL: i32 = -1;
/// 热模块内部 panic 被挡在 ABI 边界内。
pub const HOT_ERR_PANIC: i32 = -2;

/// 单个文本字段的最大字节数（UTF-8）。
pub const HOT_TEXT_CAP: usize = 128;

/// 每次热更新可以替换的界面描述。
///
/// 字段顺序、`#[repr(C)]` 和固定数组长度共同构成 ABI：不要重排字段，
/// 不要把定长数组换成指针或 `String`。新增字段只能追加并伴随
/// `HOT_SCHEMA` 递增；宿主按 schema 决定是否接受。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotFrame {
    /// 必须等于 [`HOT_ABI_VERSION`]。
    pub abi: u32,
    /// 必须等于宿主支持的 [`HOT_SCHEMA`]。
    pub schema: u32,
    /// 热模块自报的代号，仅用于界面展示，不参与兼容性判断。
    pub generation: u32,
    /// 预留给未来语义；当前必须为 0。
    pub flags: u32,
    /// 强调色，`0xRRGGBB`。
    pub accent: u32,
    /// 按钮点击时计数器增加的步长。
    pub step: i32,
    /// `title` 中有效 UTF-8 字节数。
    pub title_len: u32,
    /// `hint` 中有效 UTF-8 字节数。
    pub hint_len: u32,
    /// 按钮标题。
    pub title: [u8; HOT_TEXT_CAP],
    /// 副标题提示。
    pub hint: [u8; HOT_TEXT_CAP],
}

impl HotFrame {
    /// 全零初值；热模块从它开始填充，未写的字段保持确定值。
    pub const EMPTY: Self = Self {
        abi: 0,
        schema: 0,
        generation: 0,
        flags: 0,
        accent: 0,
        step: 0,
        title_len: 0,
        hint_len: 0,
        title: [0; HOT_TEXT_CAP],
        hint: [0; HOT_TEXT_CAP],
    };

    /// 把 `text` 写入定长数组并设置长度；超长时截断到 UTF-8 边界。
    ///
    /// 返回写入的字节数。热模块用它保证不会越过 ABI 边界。
    pub fn set_title(&mut self, text: &str) -> usize {
        let len = capped_utf8(text);
        self.title[..len].copy_from_slice(&text.as_bytes()[..len]);
        self.title_len = len as u32;
        len
    }

    /// 同 [`Self::set_title`]，写入 `hint` 字段。
    pub fn set_hint(&mut self, text: &str) -> usize {
        let len = capped_utf8(text);
        self.hint[..len].copy_from_slice(&text.as_bytes()[..len]);
        self.hint_len = len as u32;
        len
    }
}

fn capped_utf8(text: &str) -> usize {
    let mut len = text.len().min(HOT_TEXT_CAP);
    while len > 0 && !text.is_char_boundary(len) {
        len -= 1;
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_on_char_boundary() {
        let mut frame = HotFrame::EMPTY;
        let text = "界".repeat(HOT_TEXT_CAP);
        let len = frame.set_title(&text);
        assert!(len <= HOT_TEXT_CAP);
        assert!(std::str::from_utf8(&frame.title[..len]).is_ok());
    }
}
