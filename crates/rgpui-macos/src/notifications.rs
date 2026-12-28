//! macOS 原生通知实现
//!
//! 使用 `UNUserNotificationCenter`（macOS 10.14+）投递通知。
//! 旧的 `NSUserNotificationCenter` 已废弃，在 macOS 26 上其
//! `defaultUserNotificationCenter` 可返回 nil，直接发消息会触发
//! 「null reference produced」崩溃。

use block::ConcreteBlock;
use cocoa::base::{BOOL, NO, id, nil};
use cocoa::foundation::NSString;
use objc::{msg_send, runtime::Class, sel, sel_impl};
use rgpui::Result;

// 显式链接 UserNotifications.framework：仅靠 objc_getClass 可能拿到
// 尚未加载的 dyld 共享缓存类指针，直接调用其类方法会 SIGSEGV。
#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

/// 读取 NSError.localizedDescription 的可读文本。
unsafe fn error_description(error: id) -> String {
    if error.is_null() {
        return "未知错误".to_string();
    }
    let desc: id = msg_send![error, localizedDescription];
    if desc.is_null() {
        return "未知错误".to_string();
    }
    let cstr: *const std::os::raw::c_char = msg_send![desc, UTF8String];
    if cstr.is_null() {
        return "未知错误".to_string();
    }
    unsafe { std::ffi::CStr::from_ptr(cstr) }
        .to_string_lossy()
        .into_owned()
}

/// macOS 原生通知管理器
pub struct MacNotifications;

impl MacNotifications {
    /// 创建新的通知管理器
    pub fn new() -> Self {
        Self
    }

    /// 发送原生通知
    ///
    /// # 参数
    /// * `title` - 通知标题
    /// * `body` - 通知内容
    /// * `icon` - 可选的图标数据（PNG 格式；当前仅记录提示，不阻断投递）
    ///
    /// # 返回
    /// 成功排入通知队列时返回 `Ok(())`；系统类/中心/请求对象缺失时返回错误。
    /// 授权与最终投递结果由系统异步回调记录日志。
    pub fn show_notification(&self, title: &str, body: &str, icon: Option<&[u8]>) -> Result<()> {
        if icon.is_some() {
            log::warn!("macOS 原生通知暂不支持自定义图标，已忽略");
        }
        unsafe {
            // 不使用 autoreleasepool：UNUserNotificationCenter 异步持有 request/completion，
            // 局部 pool 在返回时 drain 会提前释放它们，导致后续回调 SIGSEGV。
            let Some(center_class) = Class::get("UNUserNotificationCenter") else {
                anyhow::bail!("UNUserNotificationCenter 类不可用");
            };
            let center: id = msg_send![center_class, currentNotificationCenter];
            if center.is_null() {
                anyhow::bail!("UNUserNotificationCenter.currentNotificationCenter 为 nil");
            }
            let Some(content_class) = Class::get("UNMutableNotificationContent") else {
                anyhow::bail!("UNMutableNotificationContent 类不可用");
            };
            let Some(request_class) = Class::get("UNNotificationRequest") else {
                anyhow::bail!("UNNotificationRequest 类不可用");
            };

            let content: id = msg_send![content_class, new];
            if content.is_null() {
                anyhow::bail!("创建 UNMutableNotificationContent 失败");
            }
            let title_str = NSString::alloc(nil).init_str(title);
            let _: () = msg_send![content, setTitle: title_str];
            let body_str = NSString::alloc(nil).init_str(body);
            let _: () = msg_send![content, setBody: body_str];

            let Some(uuid_class) = Class::get("NSUUID") else {
                anyhow::bail!("NSUUID 类不可用");
            };
            let uuid: id = msg_send![uuid_class, UUID];
            let identifier: id = msg_send![uuid, UUIDString];
            if identifier.is_null() {
                anyhow::bail!("生成通知标识符失败");
            }

            // trigger 为 nil 表示立即投递。
            let request: id = msg_send![request_class, requestWithIdentifier:identifier content:content trigger:nil];
            if request.is_null() {
                anyhow::bail!("创建 UNNotificationRequest 失败");
            }

            // UNAuthorizationOptionAlert | Sound | Badge = 1 | 2 | 4
            let auth_handler = ConcreteBlock::new(|granted: BOOL, error: id| {
                if granted == NO {
                    log::warn!("macOS 通知授权未通过: {}", error_description(error));
                }
            });
            let auth_handler = auth_handler.copy();
            let options: u64 = 7;
            let _: () = msg_send![center, requestAuthorizationWithOptions:options completionHandler:auth_handler.clone()];
            // 系统异步持有并稍后调用该 block；若 RcBlock 在返回时释放会触发 use-after-free SIGSEGV。
            std::mem::forget(auth_handler);

            let add_handler = ConcreteBlock::new(|error: id| {
                if !error.is_null() {
                    log::warn!("macOS 通知投递失败: {}", error_description(error));
                }
            });
            let add_handler = add_handler.copy();
            let _: () = msg_send![center, addNotificationRequest:request withCompletionHandler:add_handler.clone()];
            std::mem::forget(add_handler);
            // requestWithIdentifier:content:trigger: 返回 autoreleased 对象（+0）；
            // 本函数退出时 autoreleasepool 会 drain，必须 retain 交给系统异步持有，
            // 否则 UNUserNotificationCenter 回调时访问已释放对象会 SIGSEGV。
            let _: id = msg_send![request, retain];
            Ok(())
        }
    }
}
