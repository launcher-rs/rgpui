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
