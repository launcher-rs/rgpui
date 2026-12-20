// rgpui-cli 只产出 `rgpui` 与 `rgpui-linker` 两个可执行文件，没有对外库 API。
// 保留一个空库目标是为了让 docs.rs（`cargo rustdoc --lib`）能生成文档页；
// 否则 docs.rs 会因「no library targets found」直接判构建失败。
#![doc = include_str!("../README.md")]
