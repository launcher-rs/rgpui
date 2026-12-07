//! 跳板表：把「旧进程里的函数 RVA」映射到「补丁 DLL 里的新 RVA」。
//!
//! 应用侧 `subsecond::apply_patch` 拿到的就是这张表（`docs/own-cli.md` §3）：
//! 它按符号名把两边 join 起来，加载 DLL 后把旧地址的调用点改写成新地址。
//!
//! 照 dx 的 `create_windows_jump_table`：
//! - `map` 的 key/value **都是各自模块的 RVA**，不是运行时绝对地址；
//! - `aslr_reference` = 旧 exe 里 `main` 的 RVA；
//! - `new_base_address` = 补丁 DLL 里 `main` 的 RVA。
//! 运行时加上各自模块的基址就得到绝对地址，所以同一张表能跨进程复用。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::dev::symbols::SymbolTable;

/// 与 `subsecond_types::JumpTable` 的字段一一对应（自己定义是为了不把 CLI 绑到运行时 crate）。
#[derive(serde::Serialize)]
pub struct JumpTable {
    pub lib: PathBuf,
    /// 旧 RVA → 新 RVA。
    pub map: BTreeMap<u64, u64>,
    /// 旧 exe 里 `main` 的 RVA。
    pub aslr_reference: u64,
    /// 补丁 DLL 里 `main` 的 RVA。
    pub new_base_address: u64,
    pub ifunc_count: u64,
}

pub fn windows(
    patch: &Path,
    old: &SymbolTable,
    new: &SymbolTable,
    aslr_reference: u64,
    new_base_address: u64,
) -> Result<JumpTable> {
    anyhow::ensure!(
        aslr_reference > 0 && new_base_address > 0,
        "跳板表的两个锚点必须是 PE 导出表里 main 的 RVA（实测链接器可能生成导出跳板，\n\
         与 PDB 里的 main 不同；subsecond 用 GetProcAddress/导出地址算偏移，不能用 PDB 值）"
    );

    let mut map = BTreeMap::new();
    for (name, new_rva) in &new.symbols {
        if let Some(old_rva) = old.symbols.get(name) {
            map.insert(*old_rva, *new_rva);
        }
    }

    Ok(JumpTable {
        lib: patch.to_path_buf(),
        map,
        aslr_reference,
        new_base_address,
        ifunc_count: 0,
    })
}

/// `main` 在 PE **导出表**里的 RVA。
///
/// 这是 subsecond 计算 ASLR 偏移时用的锚点：客户端
/// `GetProcAddress(GetModuleHandle(NULL), "main")` 拿到的是导出地址，加载补丁后
/// `lib.get::<*const ()>(b"main")` 拿到的也是导出地址。因此跳板表里的两个锚点必须
/// 取导出表的 RVA——实测 link.exe 会为 `/EXPORT:main` 生成额外跳板：
/// 补丁 PDB 里 `main` 是 0xac60，导出表却是 0x1695，差 0x95cb。用 PDB 值会让
/// 所有新函数地址整体偏移，补丁装载成功但下一帧渲染直接 access violation。
pub fn main_export_rva(path: &Path) -> Result<u64> {
    use object::read::Object as _;

    let bytes = std::fs::read(path).with_context(|| format!("读不了 {}", path.display()))?;
    let file = object::File::parse(bytes.as_slice())
        .with_context(|| format!("{} 不是可解析的 PE", path.display()))?;
    // object 的 PE 导出地址是 VA（含 ImageBase），而跳板表要的是 RVA。
    let base = file.relative_address_base();
    file.exports()?
        .into_iter()
        .find(|export| export.name() == b"main")
        .map(|export| export.address() - base)
        .with_context(|| {
            format!(
                "{} 没有导出 `main`（胖构建/补丁链接都要 /EXPORT:main）",
                path.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::windows;
    use crate::dev::symbols::SymbolTable;
    use std::collections::HashMap;
    use std::path::Path;

    fn table(pairs: &[(&str, u64)]) -> SymbolTable {
        let mut symbols = HashMap::new();
        for (name, rva) in pairs {
            symbols.insert(name.to_string(), *rva);
        }
        SymbolTable {
            symbols,
            publics: pairs.len(),
            data: 0,
        }
    }

    /// 只有两边都有的符号才进 map；`main` 分别作为两侧的基准。
    #[test]
    fn joins_by_symbol_name() {
        let old = table(&[("main", 0x1000), ("_keep", 0x2000), ("_gone", 0x3000)]);
        let new = table(&[("main", 0x800), ("_keep", 0x900), ("_added", 0xa00)]);
        // 锚点由 PE 导出表提供（这里直接用测试值），不再从 PDB 猜。
        let table = windows(Path::new("patch.dll"), &old, &new, 0x1000, 0x800).expect("建表");

        assert_eq!(table.aslr_reference, 0x1000);
        assert_eq!(table.new_base_address, 0x800);
        assert_eq!(table.map.len(), 2, "只有 main 和 _keep 两边都有");
        assert_eq!(table.map.get(&0x2000), Some(&0x900));
        assert_eq!(table.map.get(&0x0000), None, "单边符号不入表");
    }
}
