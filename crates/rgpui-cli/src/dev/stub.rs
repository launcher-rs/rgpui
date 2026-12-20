//! stub.o：把「补丁 DLL 引用、但补丁 DLL 不包含」的符号，定义成**运行中进程里的绝对地址**。
//!
//! 这是替代 dx 的最后一块硬骨头（见 `docs/own-cli.md` §3.1）。不做它的后果实测过：
//! 直接拿构建 exe 的参数重放，会得到一个和应用等大的 DLL（28111 KB vs exe 28110 KB），
//! std 的 `___rust_alloc` 全在里面——补丁里那份 std 永远不会被调用。
//!
//! 做法（照 dx 的 `create_undefined_symbol_stub`）：
//! 1. 读所有 tip 对象的符号表，取 `undefined - defined` 的差集；
//! 2. 每个符号去旧 exe 的 PDB 里查 RVA，换算成运行时地址 `aslr_reference + (rva - main_rva)`；
//! 3. 代码符号在 `.text` 里造跳板（Windows x64：`movabs rax, imm64; jmp rax`），
//!    `__imp_xxx` 这类导入符号在 `.data` 里放 8 字节地址。

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use object::read::{Object as _, ObjectSymbol as _};
use object::write::{Object, StandardSection, Symbol, SymbolSection};
use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};

use crate::dev::symbols::SymbolTable;

/// 从一个对象文件里读出未定义/已定义符号。
pub fn collect_object(
    path: &Path,
    undefined: &mut BTreeSet<String>,
    defined: &mut BTreeSet<String>,
) {
    let Ok(data) = std::fs::read(path) else {
        return;
    };
    let Ok(file) = object::File::parse(data.as_slice()) else {
        // `symbols.o` 之类由 rustc 生成的对象也走这里；解析不了就跳过，不中断。
        return;
    };
    for symbol in file.symbols() {
        let Ok(name) = symbol.name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        // 只看「跨对象可见」的符号：本地符号（.file / .text 之类）不需要外部定义。
        if symbol.is_local() {
            continue;
        }
        if symbol.is_undefined() {
            undefined.insert(name.to_string());
        } else {
            defined.insert(name.to_string());
        }
    }
}

/// 需要 stub 提供地址的符号：`undefined - defined`。
pub fn missing_symbols(objects: &[std::path::PathBuf]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut undefined = BTreeSet::new();
    let mut defined = BTreeSet::new();
    for path in objects {
        collect_object(path, &mut undefined, &mut defined);
    }
    for name in &defined {
        undefined.remove(name);
    }
    (undefined, defined)
}

pub struct StubOptions<'a> {
    /// 旧 exe 的符号表（名字 → RVA）。
    pub symbols: &'a SymbolTable,
    /// 运行时 `main` 的绝对地址。
    pub aslr_reference: u64,
    /// 需要提供地址的符号。
    pub missing: &'a BTreeSet<String>,
    /// 旧 exe 导出表里 `main` 的 RVA。给了就优先用它（与客户端上报的运行时地址同源）；
    /// 不给就从 PDB 的 `main` 取（离线验证够用）。
    pub main_rva: Option<u64>,
}

pub struct StubReport {
    pub bytes: Vec<u8>,
    /// 真正写了跳板的符号数。
    pub resolved: usize,
    /// 符号表里查不到（外部导入、或文件名）而被跳过的。
    pub skipped: Vec<String>,
}

pub fn build(opts: StubOptions<'_>) -> Result<StubReport> {
    let mut obj = Object::new(BinaryFormat::Coff, Architecture::X86_64, Endianness::Little);

    // ASLR 偏移 = 运行时 main 地址 - 静态 main RVA。两个地址都得来自导出表，
    // 因为客户端GetProcAddress 拿到的是导出地址（PDB 里的 main 可能是另一个符号）。
    let main_rva = match opts.main_rva {
        Some(rva) => rva,
        None => opts
            .symbols
            .get("main")
            .context("旧 exe 的符号表里没有 `main`，无法换算 ASLR 偏移")?,
    };
    let aslr_reference = opts.aslr_reference;
    anyhow::ensure!(
        aslr_reference >= main_rva,
        "aslr_reference（0x{aslr_reference:x}）小于 main 的 RVA（0x{main_rva:x}），值不对"
    );
    let aslr_offset = aslr_reference - main_rva;

    let text = obj.section_id(StandardSection::Text);
    let data = obj.section_id(StandardSection::Data);
    let mut resolved = 0;
    let mut skipped = Vec::new();

    for name in opts.missing {
        // 链接器会给导入符号加 `__imp_` 前缀并期望一个「指向指针的指针」。
        let lookup = name.strip_prefix("__imp_").unwrap_or(name);
        let Some(rva) = opts.symbols.get(lookup) else {
            skipped.push(name.clone());
            continue;
        };
        let address = rva + aslr_offset;

        if name.starts_with("__imp_") {
            // 数据符号：在 .data 里放一个 8 字节的绝对地址，符号指向它。
            let value = obj.append_section_data(data, &address.to_le_bytes(), 8);
            obj.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value,
                size: 8,
                kind: SymbolKind::Data,
                scope: SymbolScope::Linkage,
                weak: false,
                section: SymbolSection::Section(data),
                flags: SymbolFlags::None,
            });
            resolved += 1;
            continue;
        }

        // 代码符号：`movabs rax, imm64; jmp rax`（2 + 8 + 2 = 12 字节）。
        // 用绝对跳转而不是 `jmp rel32`：目标在另一个模块里，相对距离超范围。
        let mut code = Vec::with_capacity(12);
        code.extend_from_slice(&[0x48, 0xB8]); // movabs rax, imm64
        code.extend_from_slice(&address.to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xE0]); // jmp rax

        let value = obj.append_section_data(text, &code, 16);
        obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value,
            size: code.len() as u64,
            kind: SymbolKind::Text,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Section(text),
            flags: SymbolFlags::None,
        });
        resolved += 1;
    }

    let bytes = obj.write().context("写 COFF 对象失败")?;
    Ok(StubReport {
        bytes,
        resolved,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::read::ObjectSection as _;

    fn table(pairs: &[(&str, u64)]) -> SymbolTable {
        let mut symbols = std::collections::HashMap::new();
        for (name, rva) in pairs {
            symbols.insert(name.to_string(), *rva);
        }
        SymbolTable {
            symbols,
            publics: pairs.len(),
            data: 0,
        }
    }

    /// 跳板必须是 12 字节的 `48 B8 <imm64> FF E0`，且地址已加上 ASLR 偏移。
    #[test]
    fn writes_x64_thunk_for_text_symbols() {
        let symbols = table(&[("main", 0x1000), ("_rgpui_render", 0x2000)]);
        let mut missing = BTreeSet::new();
        missing.insert("_rgpui_render".to_string());
        let report = build(StubOptions {
            symbols: &symbols,
            aslr_reference: 0x1_4000_1000, // 静态 main RVA 0x1000 → 偏移 0x1_4000_0000
            missing: &missing,
            main_rva: None,
        })
        .expect("生成 stub");
        assert_eq!(report.resolved, 1);
        assert!(report.skipped.is_empty());

        let file = object::File::parse(report.bytes.as_slice()).expect("解析生成的 COFF");
        let text = file.section_by_name(".text").expect("有 .text");
        let bytes = text.data().expect("有段数据");
        assert_eq!(bytes.len(), 12);
        assert_eq!(&bytes[..2], &[0x48, 0xB8]);
        assert_eq!(&bytes[10..12], &[0xFF, 0xE0]);
        let address = u64::from_le_bytes(bytes[2..10].try_into().unwrap());
        assert_eq!(address, 0x1_4000_2000, "静态 RVA 0x2000 + 偏移");
    }

    /// `__imp_xxx` 走 .data，内容是 8 字节地址。
    ///
    /// 注意查表时**去掉** `__imp_` 前缀：PDB 里的导入符号名不带它（dx 也是这么查的）。
    #[test]
    fn writes_pointer_for_import_symbols() {
        let symbols = table(&[("main", 0x1000), ("getenv", 0x3000)]);
        let mut missing = BTreeSet::new();
        missing.insert("__imp_getenv".to_string());
        let report = build(StubOptions {
            symbols: &symbols,
            aslr_reference: 0x1000,
            missing: &missing,
            main_rva: None,
        })
        .expect("生成 stub");
        assert_eq!(report.resolved, 1);

        let file = object::File::parse(report.bytes.as_slice()).expect("解析");
        let data = file.section_by_name(".data").expect("有 .data");
        let bytes = data.data().expect("有段数据");
        assert_eq!(
            u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            0x3000,
            "aslr_reference == main_rva 时偏移为 0"
        );
    }

    /// 查不到的符号要报告而不是静默丢——它们最后会变成链接错误。
    #[test]
    fn reports_unresolved_symbols() {
        let symbols = table(&[("main", 0x1000)]);
        let mut missing = BTreeSet::new();
        missing.insert("_mystery".to_string());
        let report = build(StubOptions {
            symbols: &symbols,
            aslr_reference: 0x1000,
            missing: &missing,
            main_rva: None,
        })
        .expect("生成 stub");
        assert_eq!(report.resolved, 0);
        assert_eq!(report.skipped, vec!["_mystery".to_string()]);
    }
}
