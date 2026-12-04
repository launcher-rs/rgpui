# mobile_lab

rgpui 移动端基础能力实验室示例（桌面预览 + Android 入口）。

## 覆盖能力

- 系统：平台信息、电池状态、网络状态、点击/触摸、振动、软键盘请求
- 文件：选文件/选目录、列目录、临时文件写读探针、`prompt_for_new_path` 保存文本（SAF/路径）
- 权限：通知/相机/麦克风/定位/相册媒体库/辅助功能/录屏/输入监控 的检查与请求
- 系统集成：剪贴板读写、发送通知、`open_url` / `mailto`

## 桌面运行

```bash
cargo run -p mobile_lab
```

## Android（检查）

```bash
cargo check -p mobile_lab --target aarch64-linux-android
```

## 说明

- 本示例用于验证 rgpui 基础能力与移动端适配，不是业务流程。
- 相机/相册“采集/选择图片数据”属于后续平台能力扩展；当前先覆盖权限与文件/链接/通知等通用链路。
