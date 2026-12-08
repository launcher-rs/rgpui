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
    Ok(join(patch, old, new, aslr_reference, new_base_address))
}

/// Linux / Android 版（ELF `.symtab`）。
///
/// 字段语义与 [`windows`] 完全一致，只是「符号名 → 地址」来自 ELF 而不是 PDB。
/// dx 的 `create_native_jump_table` 走的就是这条路；Linux/Android 上 `main` 哨兵
/// 的名字就是 `main`（dx 只有 macOS/iOS 用 `_main`）。
///
/// 锚点必须三个字段同源：`map` 的 value 是补丁 ELF 的 `st_value`，
/// `aslr_reference`/`new_base_address` 也得是各自 ELF `.symtab` 里 `main` 的 `st_value`。
/// 混用 dynsym（运行时 `dlsym` 看到的地址）会在 Android 上整体偏移——正如 Windows
/// 上不能用 PDB 的 `main` 代替导出表地址。
pub fn native(
    patch: &Path,
    old: &SymbolTable,
    new: &SymbolTable,
    aslr_reference: u64,
    new_base_address: u64,
) -> Result<JumpTable> {
    anyhow::ensure!(
        aslr_reference > 0 && new_base_address > 0,
        "跳板表的两个锚点必须是 ELF .symtab 里 main 的地址（strip 掉符号表就取不到）"
    );
    Ok(join(patch, old, new, aslr_reference, new_base_address))
}

/// 两边符号表按名字 join 成 `旧地址 → 新地址`。Windows / ELF 共用。
fn join(
    patch: &Path,
    old: &SymbolTable,
    new: &SymbolTable,
    aslr_reference: u64,
    new_base_address: u64,
) -> JumpTable {
    let mut map = BTreeMap::new();
    for (name, new_addr) in &new.symbols {
        if let Some(old_addr) = old.symbols.get(name) {
            map.insert(*old_addr, *new_addr);
        }
    }

    JumpTable {
        lib: patch.to_path_buf(),
        map,
        aslr_reference,
        new_base_address,
        ifunc_count: 0,
    }
}

/// `main` 在 ELF `.symtab` 里的静态地址（st_value）。
///
/// 与 [`main_export_rva`] 的 Windows 版对应，但**没有**「导出表 vs PDB 地址不同」的坑：
/// ELF 的 `subsecond::aslr_reference()` 就是 `dlsym(RTLD_DEFAULT, "main")`，取的是
/// 动态符号表里的 `main`；Android 上我们导出的哨兵（`rgpui_android::aslr_anchor::main`）
/// 在 `.symtab` 与 `.dynsym` 里的 st_value 相同，因此从 `.symtab` 读即可与 dx 的
/// `create_native_jump_table` 保持同源。
pub fn main_elf_address(path: &Path) -> Result<u64> {
    use object::read::{Object as _, ObjectSymbol as _};

    let bytes = std::fs::read(path).with_context(|| format!("读不了 {}", path.display()))?;
    let file = object::File::parse(bytes.as_slice())
        .with_context(|| format!("{} 不是可解析的 ELF", path.display()))?;
    file.symbols()
        .find(|symbol| symbol.name() == Ok("main") && !symbol.is_undefined())
        .map(|symbol| symbol.address())
        .with_context(|| {
            format!(
                "{} 的 .symtab 里没有已定义的 `main`（Android 需编进 rgpui_android::aslr_anchor 的哨兵，且不能 strip）",
                path.display()
            )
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
    use super::{main_elf_address, native, windows};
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

    /// ELF 版 join 与 Windows 版字段语义一致：按名字 join，锚点原样写入。
    #[test]
    fn native_joins_by_symbol_name() {
        let old = table(&[("main", 0x1000), ("_keep", 0x2000), ("_gone", 0x3000)]);
        let new = table(&[("main", 0x800), ("_keep", 0x900), ("_added", 0xa00)]);
        let table = native(Path::new("patch.so"), &old, &new, 0x1000, 0x800).expect("建表");

        assert_eq!(table.aslr_reference, 0x1000);
        assert_eq!(table.new_base_address, 0x800);
        assert_eq!(table.map.len(), 2, "只有 main 和 _keep 两边都有");
        assert_eq!(table.map.get(&0x2000), Some(&0x900));
        assert_eq!(table.map.get(&0x0000), None, "单边符号不入表");
    }

    /// 从真实 ELF object 的 .symtab 读 main 地址（非 0 时才有效）。
    #[test]
    fn main_elf_address_reads_symtab() {
        use object::write::{Object, StandardSection, Symbol, SymbolSection};
        use object::{
            Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope,
        };

        let mut obj = Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
        let text = obj.section_id(StandardSection::Text);
        let value = obj.append_section_data(text, &[0xcc; 16], 4);
        obj.add_symbol(Symbol {
            name: b"main".to_vec(),
            value,
            size: 16,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        let path = std::env::temp_dir().join(format!("rgpui-elf-main-{}.o", std::process::id()));
        std::fs::write(&path, obj.write().expect("写 ELF")).expect("落盘");

        assert_eq!(main_elf_address(&path).expect("读 main 地址"), value);
        let _ = std::fs::remove_file(&path);
    }
}
