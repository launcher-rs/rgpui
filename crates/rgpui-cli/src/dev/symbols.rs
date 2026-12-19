//! 符号表：从 msvc 的 PDB 里取出「符号名 → RVA」。
//!
//! 这是跳板表的一半（另一半是补丁 DLL 的 PDB，见 `docs/own-cli.md` §3）：
//! 运行时要把「旧进程里的函数地址」改写成「新 DLL 里的函数地址」，
//! 而这两边都得靠符号名对齐——地址是 ASLR 后才知道的。
//!
//! 关键前提：`debug = 0` 的 profile **仍然**产出 PDB（msvc 的 publics-only），
//! 所以热更新专用的 `rgpui-hot` 不用为了符号表把完整调试信息打开。

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use pdb::FallibleIterator;

/// 一份 PDB 里的符号表。
pub struct SymbolTable {
    /// 符号名 → 模块内 RVA。
    pub symbols: HashMap<String, u64>,
    pub publics: usize,
    pub data: usize,
}

/// 只读 public 符号——dx 的补丁侧跳板表用的就是这一份。
///
/// Data 符号（静态变量、vtable、导入指针）不能进跳板表：subsecond 的 map 会被当成
/// 「旧函数地址 → 新函数地址」查，一旦某个名字两边一边是函数一边是数据，调用就会
/// 跳进非代码地址，表现为补丁装载成功、下一帧渲染直接 access violation。
pub fn load_publics(pdb_path: &Path) -> Result<SymbolTable> {
    load_inner(pdb_path, false)
}

/// public + data：旧 exe 的 stub 要用数据符号算绝对地址。
pub fn load(pdb_path: &Path) -> Result<SymbolTable> {
    load_inner(pdb_path, true)
}

fn load_inner(pdb_path: &Path, include_data: bool) -> Result<SymbolTable> {
    let file = std::fs::File::open(pdb_path)
        .with_context(|| format!("打不开 PDB：{}", pdb_path.display()))?;
    let mut pdb = pdb::PDB::open(file).context("PDB 格式无法解析（是不是别的编译器产的？）")?;
    let global = pdb.global_symbols().context("读 global symbols 失败")?;
    let address_map = pdb.address_map().context("读 section 布局失败")?;

    let mut symbols = HashMap::new();
    let mut publics = 0;
    let mut data = 0;
    let mut iter = global.iter();
    while let Ok(Some(symbol)) = iter.next() {
        match symbol.parse() {
            Ok(pdb::SymbolData::Public(info)) => {
                publics += 1;
                if let Some(rva) = info.offset.to_rva(&address_map) {
                    symbols.insert(info.name.to_string().to_string(), rva.0 as u64);
                }
            }
            Ok(pdb::SymbolData::Data(info)) => {
                data += 1;
                if include_data {
                    if let Some(rva) = info.offset.to_rva(&address_map) {
                        symbols.insert(info.name.to_string().to_string(), rva.0 as u64);
                    }
                }
            }
            _ => {}
        }
    }

    Ok(SymbolTable {
        symbols,
        publics,
        data,
    })
}

/// 同一个名字在 PDB 里可能有多条 public 记录；`load` 的 HashMap 只留最后一条，
/// 排查「导出地址与 PDB 地址对不上」时要把它们全列出来。
pub fn all_named(pdb_path: &Path, wanted: &str) -> Result<Vec<(String, u64)>> {
    let file = std::fs::File::open(pdb_path)
        .with_context(|| format!("打不开 PDB：{}", pdb_path.display()))?;
    let mut pdb = pdb::PDB::open(file).context("PDB 格式无法解析")?;
    let global = pdb.global_symbols().context("读 global symbols 失败")?;
    let address_map = pdb.address_map().context("读 section 布局失败")?;
    let mut found = Vec::new();
    let mut iter = global.iter();
    while let Ok(Some(symbol)) = iter.next() {
        if let Ok(pdb::SymbolData::Public(info)) = symbol.parse() {
            let name = info.name.to_string().to_string();
            if name == wanted {
                if let Some(rva) = info.offset.to_rva(&address_map) {
                    found.push((name, rva.0 as u64));
                }
            }
        }
    }
    Ok(found)
}

/// 从 ELF 的 `.symtab` 读「符号名 → 编译期地址」。
///
/// Linux / Android 的符号表在二进制内部（不像 Windows 要外部 PDB），用 `object` 直接读。
/// 与 dx 的 `create_native_jump_table` 同源：`obj.symbols()` 取**所有**符号（含本地、
/// undefined、weak），`s.address()` 就是 ELF 虚拟地址；`subsecond::aslr_reference()` 在
/// 运行时返回的 `main` 绝对地址减它得到 ASLR slide。
///
/// # 为什么跳过 undefined
///
/// ELF 未定义符号（外部导入）的 `address()` 是 0。若收进表，跳板表的 map 会把
/// `0 → 0` 之类的假地址下发，崩溃点在补丁装载后的第一次调用。dx 把 undefined 存成 0
/// 是为了对齐它自己的 stub 逻辑；我们这里只做「旧地址 → 新地址」的 join，0 地址没有意义。
pub fn load_elf(path: &Path) -> Result<SymbolTable> {
    use object::read::{Object as _, ObjectSymbol as _};

    let bytes = std::fs::read(path).with_context(|| format!("读不了 {}", path.display()))?;
    let file = object::File::parse(bytes.as_slice())
        .with_context(|| format!("{} 不是可解析的 ELF", path.display()))?;

    let mut symbols = HashMap::new();
    let mut defined = 0;
    let mut skipped = 0;
    for symbol in file.symbols() {
        let Ok(name) = symbol.name() else {
            skipped += 1;
            continue;
        };
        if name.is_empty() || symbol.is_undefined() {
            skipped += 1;
            continue;
        }
        symbols.insert(name.to_string(), symbol.address());
        defined += 1;
    }
    anyhow::ensure!(
        !symbols.is_empty(),
        "{} 里没有已定义的 ELF 符号——是不是 strip 过？跳板表需要 .symtab",
        path.display()
    );

    Ok(SymbolTable {
        symbols,
        publics: defined,
        data: skipped,
    })
}

impl SymbolTable {
    pub fn get(&self, name: &str) -> Option<u64> {
        self.symbols.get(name).copied()
    }

    /// 名字里含 `needle` 的所有符号，按名字排序。
    pub fn matching(&self, needle: &str) -> Vec<(&str, u64)> {
        let mut found: Vec<(&str, u64)> = self
            .symbols
            .iter()
            .filter(|(name, _)| name.contains(needle))
            .map(|(name, addr)| (name.as_str(), *addr))
            .collect();
        found.sort();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::write::{Object, StandardSection, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};

    /// 造一个带 main/helper 已定义符号、external 未定义符号的 ELF object。
    fn write_elf(path: &Path) {
        let mut obj = Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
        let text = obj.section_id(StandardSection::Text);
        let value = obj.append_section_data(text, &[0xcc; 16], 4);
        for name in [b"main".as_slice(), b"helper".as_slice()] {
            obj.add_symbol(Symbol {
                name: name.to_vec(),
                value,
                size: 16,
                kind: SymbolKind::Text,
                scope: SymbolScope::Linkage,
                weak: false,
                section: SymbolSection::Section(text),
                flags: SymbolFlags::None,
            });
        }
        // undefined：ELF 的 address() 会是 0，load_elf 必须跳过它。
        obj.add_symbol(Symbol {
            name: b"external".to_vec(),
            value: 0,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        let bytes = obj.write().expect("写 ELF object");
        std::fs::write(path, bytes).expect("落盘 ELF");
    }

    #[test]
    fn load_elf_reads_defined_symbols_and_skips_undefined() {
        let path = std::env::temp_dir().join(format!("rgpui-elf-symbols-{}.o", std::process::id()));
        write_elf(&path);

        let table = load_elf(&path).expect("读 ELF 符号表");
        assert_eq!(
            table.get("main"),
            Some(0),
            "造的 object 里 main 在第 0 字节"
        );
        assert_eq!(table.get("helper"), Some(0));
        assert_eq!(table.get("external"), None, "undefined 不能进跳板表");
        assert_eq!(table.publics, 2);
        assert_eq!(table.data, 1, "external 被计入 skipped");

        let _ = std::fs::remove_file(&path);
    }
}
