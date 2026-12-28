use crate::media::core_media::{CMSampleBuffer, CMSampleBufferRef};
use crate::ns_string;
use anyhow::{Result, anyhow};
use block::ConcreteBlock;
use cocoa::{
    base::{BOOL, NO, id, nil},
    foundation::NSArray,
};
use core_foundation::base::TCFType;
use core_graphics::{
    display::{
        CGDirectDisplayID, CGDisplayCopyDisplayMode, CGDisplayModeGetPixelHeight,
        CGDisplayModeGetPixelWidth, CGDisplayModeRelease,
    },
    geometry::CGRect,
};
use ctor::ctor;
use futures::channel::oneshot;
use metal::NSInteger;
use objc::{
    class,
    declare::ClassDecl,
    msg_send,
    runtime::{Class, Object, Sel},
    sel, sel_impl,
};
use rgpui::collections::HashMap;
use rgpui::{
    DevicePixels, ForegroundExecutor, ScreenCaptureFrame, ScreenCaptureSource, ScreenCaptureStream,
    SharedString, SourceMetadata, size,
};
use std::{cell::RefCell, ffi::c_void, mem, ptr, rc::Rc};

use crate::NSStringExt;

// 显式链接 ScreenCaptureKit，避免仅凭 objc_getClass 拿到未加载的共享缓存类指针。
#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}

/// 捕获源底层对象：显示器（SCDisplay）或独立窗口（SCWindow）。
#[derive(Clone)]
enum CaptureObject {
    Display(id),
    Window(id),
}

impl CaptureObject {
    fn as_ptr(&self) -> id {
        match self {
            Self::Display(ptr) | Self::Window(ptr) => *ptr,
        }
    }
}

#[derive(Clone)]
pub struct MacScreenCaptureSource {
    object: CaptureObject,
    meta: Option<ScreenMeta>,
}

pub struct MacScreenCaptureStream {
    sc_stream: id,
    sc_stream_output: id,
    meta: SourceMetadata,
}

static mut DELEGATE_CLASS: *const Class = ptr::null();
static mut OUTPUT_CLASS: *const Class = ptr::null();
const FRAME_CALLBACK_IVAR: &str = "frame_callback";

#[allow(non_upper_case_globals)]
const SCStreamOutputTypeScreen: NSInteger = 0;

impl ScreenCaptureSource for MacScreenCaptureSource {
    fn metadata(&self) -> Result<SourceMetadata> {
        unsafe {
            match self.object {
                CaptureObject::Display(sc_display) => {
                    let display_id: CGDirectDisplayID = msg_send![sc_display, displayID];
                    let display_mode_ref = CGDisplayCopyDisplayMode(display_id);
                    let width = CGDisplayModeGetPixelWidth(display_mode_ref);
                    let height = CGDisplayModeGetPixelHeight(display_mode_ref);
                    CGDisplayModeRelease(display_mode_ref);

                    let (label, is_main) = self
                        .meta
                        .clone()
                        .map(|meta| (meta.label, meta.is_main))
                        .unzip();

                    Ok(SourceMetadata {
                        id: display_id as u64,
                        label,
                        is_main,
                        resolution: size(DevicePixels(width as i32), DevicePixels(height as i32)),
                    })
                }
                CaptureObject::Window(sc_window) => {
                    let window_id: u32 = msg_send![sc_window, windowID];
                    let frame: CGRect = msg_send![sc_window, frame];
                    Ok(SourceMetadata {
                        id: window_id as u64,
                        label: self.meta.as_ref().map(|meta| meta.label.clone()),
                        is_main: None,
                        resolution: size(
                            DevicePixels(frame.size.width as i32),
                            DevicePixels(frame.size.height as i32),
                        ),
                    })
                }
            }
        }
    }

    fn stream(
        &self,
        _foreground_executor: &ForegroundExecutor,
        frame_callback: Box<dyn Fn(ScreenCaptureFrame) + Send>,
    ) -> oneshot::Receiver<Result<Box<dyn ScreenCaptureStream>>> {
        unsafe {
            let (tx, rx) = oneshot::channel();
            let stream: id = msg_send![class!(SCStream), alloc];
            let filter: id = msg_send![class!(SCContentFilter), alloc];
            let configuration: id = msg_send![class!(SCStreamConfiguration), alloc];
            let delegate: id = msg_send![DELEGATE_CLASS, alloc];
            let output: id = msg_send![OUTPUT_CLASS, alloc];

            let filter: id = match self.object {
                CaptureObject::Display(display) => {
                    let excluded_windows = NSArray::array(nil);
                    msg_send![filter, initWithDisplay:display excludingWindows:excluded_windows]
                }
                CaptureObject::Window(window) => {
                    msg_send![filter, initWithDesktopIndependentWindow:window]
                }
            };
            if filter.is_null() {
                let _: () = msg_send![stream, release];
                let _: () = msg_send![configuration, release];
                let _: () = msg_send![delegate, release];
                let _: () = msg_send![output, release];
                tx.send(Err(anyhow!("创建 SCContentFilter 失败"))).ok();
                return rx;
            }
            let configuration: id = msg_send![configuration, init];
            let _: id = msg_send![configuration, setScalesToFit: true];
            let _: id = msg_send![configuration, setPixelFormat: 0x42475241];
            let delegate: id = msg_send![delegate, init];
            let output: id = msg_send![output, init];

            output.as_mut().unwrap().set_ivar(
                FRAME_CALLBACK_IVAR,
                Box::into_raw(Box::new(frame_callback)) as *mut c_void,
            );

            let meta = match self.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    let _: () = msg_send![filter, release];
                    let _: () = msg_send![stream, release];
                    let _: () = msg_send![configuration, release];
                    let _: () = msg_send![delegate, release];
                    let _: () = msg_send![output, release];
                    tx.send(Err(e)).ok();
                    return rx;
                }
            };
            let _: id = msg_send![configuration, setWidth: meta.resolution.width.0 as i64];
            let _: id = msg_send![configuration, setHeight: meta.resolution.height.0 as i64];
            let stream: id = msg_send![stream, initWithFilter:filter configuration:configuration delegate:delegate];

            // 流内部包含 filter、configuration 和 delegate，因此我们在这里释放它们
            // 以防止流被丢弃时内存泄漏
            let _: () = msg_send![filter, release];
            let _: () = msg_send![configuration, release];
            let _: () = msg_send![delegate, release];

            let mut error: id = nil;
            let _: () = msg_send![stream, addStreamOutput:output type:SCStreamOutputTypeScreen sampleHandlerQueue:0 error:&mut error as *mut id];
            if error != nil {
                let message: id = msg_send![error, localizedDescription];
                let _: () = msg_send![stream, release];
                let _: () = msg_send![output, release];
                tx.send(Err(anyhow!("failed to add stream output {message:?}")))
                    .ok();
                return rx;
            }

            let tx = Rc::new(RefCell::new(Some(tx)));
            let handler = ConcreteBlock::new({
                move |error: id| {
                    let result = if error == nil {
                        let stream = MacScreenCaptureStream {
                            meta: meta.clone(),
                            sc_stream: stream,
                            sc_stream_output: output,
                        };
                        Ok(Box::new(stream) as Box<dyn ScreenCaptureStream>)
                    } else {
                        let _: () = msg_send![stream, release];
                        let _: () = msg_send![output, release];
                        let message: id = msg_send![error, localizedDescription];
                        Err(anyhow!("failed to start screen capture stream {message:?}"))
                    };
                    if let Some(tx) = tx.borrow_mut().take() {
                        tx.send(result).ok();
                    }
                }
            });
            let handler = handler.copy();
            let _: () = msg_send![stream, startCaptureWithCompletionHandler:handler];
            rx
        }
    }
}

impl Drop for MacScreenCaptureSource {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.object.as_ptr(), release];
        }
    }
}

impl ScreenCaptureStream for MacScreenCaptureStream {
    fn metadata(&self) -> Result<SourceMetadata> {
        Ok(self.meta.clone())
    }
}

impl Drop for MacScreenCaptureStream {
    fn drop(&mut self) {
        unsafe {
            let mut error: id = nil;
            let _: () = msg_send![self.sc_stream, removeStreamOutput:self.sc_stream_output type:SCStreamOutputTypeScreen error:&mut error as *mut _];
            if error != nil {
                let message: id = msg_send![error, localizedDescription];
                log::error!("failed to add stream  output {message:?}");
            }

            let handler = ConcreteBlock::new(move |error: id| {
                if error != nil {
                    let message: id = msg_send![error, localizedDescription];
                    log::error!("failed to stop screen capture stream {message:?}");
                }
            });
            let block = handler.copy();
            let _: () = msg_send![self.sc_stream, stopCaptureWithCompletionHandler:block];
            let _: () = msg_send![self.sc_stream, release];
            let _: () = msg_send![self.sc_stream_output, release];
        }
    }
}

#[derive(Clone)]
struct ScreenMeta {
    label: SharedString,
    // 这是带有菜单栏的屏幕吗？
    is_main: bool,
}

unsafe fn screen_id_to_human_label() -> HashMap<CGDirectDisplayID, ScreenMeta> {
    let screens: id = msg_send![class!(NSScreen), screens];
    let count: usize = msg_send![screens, count];
    let mut map = HashMap::default();
    let screen_number_key = unsafe { ns_string("NSScreenNumber") };
    for i in 0..count {
        let screen: id = msg_send![screens, objectAtIndex: i];
        let device_desc: id = msg_send![screen, deviceDescription];
        if device_desc == nil {
            continue;
        }

        let nsnumber: id = msg_send![device_desc, objectForKey: screen_number_key];
        if nsnumber == nil {
            continue;
        }

        let screen_id: u32 = msg_send![nsnumber, unsignedIntValue];

        let name: id = msg_send![screen, localizedName];
        if name != nil {
            map.insert(
                screen_id,
                ScreenMeta {
                    label: SharedString::from(unsafe { name.to_str() }),
                    is_main: i == 0,
                },
            );
        }
    }
    map
}

/// 读取窗口捕获源的显示名称（优先窗口标题，回退到所属应用名）。
unsafe fn window_label(window: id, window_id: u32) -> SharedString {
    let title: id = msg_send![window, title];
    if title != nil {
        let text = unsafe { title.to_str() };
        if !text.is_empty() {
            return SharedString::from(text);
        }
    }
    let app: id = msg_send![window, owningApplication];
    if app != nil {
        let app_name: id = msg_send![app, applicationName];
        if app_name != nil {
            let text = unsafe { app_name.to_str() };
            if !text.is_empty() {
                return SharedString::from(text);
            }
        }
    }
    format!("窗口 {window_id}").into()
}

/// 枚举屏幕可捕获源：显示器在前、可见窗口在后。
///
/// 使用 macOS 12.3+ 的 `getShareableContentWithCompletionHandler:`
/// 一次拿到 displays 与 windows；旧接口
/// `getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:`
/// 不返回窗口源，已废弃。
pub(crate) fn get_sources() -> oneshot::Receiver<Result<Vec<Rc<dyn ScreenCaptureSource>>>> {
    unsafe {
        let (tx, rx) = oneshot::channel();
        let tx = Rc::new(RefCell::new(Some(tx)));
        let screen_id_to_label = screen_id_to_human_label();
        let block = ConcreteBlock::new(move |shareable_content: id, error: id| {
            let Some(tx) = tx.borrow_mut().take() else {
                return;
            };

            let result = if error == nil {
                let mut result = Vec::new();
                let displays: id = msg_send![shareable_content, displays];
                for i in 0..displays.count() {
                    let display = displays.objectAtIndex(i);
                    let display_id: CGDirectDisplayID = msg_send![display, displayID];
                    let meta = screen_id_to_label.get(&display_id).cloned();
                    let source = MacScreenCaptureSource {
                        object: CaptureObject::Display(msg_send![display, retain]),
                        meta,
                    };
                    result.push(Rc::new(source) as Rc<dyn ScreenCaptureSource>);
                }
                let windows: id = msg_send![shareable_content, windows];
                for i in 0..windows.count() {
                    let window = windows.objectAtIndex(i);
                    let on_screen: BOOL = msg_send![window, isOnScreen];
                    if on_screen == NO {
                        continue;
                    }
                    let frame: CGRect = msg_send![window, frame];
                    if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                        continue;
                    }
                    let window_id: u32 = msg_send![window, windowID];
                    let source = MacScreenCaptureSource {
                        object: CaptureObject::Window(msg_send![window, retain]),
                        meta: Some(ScreenMeta {
                            label: window_label(window, window_id),
                            is_main: false,
                        }),
                    };
                    result.push(Rc::new(source) as Rc<dyn ScreenCaptureSource>);
                }
                Ok(result)
            } else {
                let msg: id = msg_send![error, localizedDescription];
                Err(anyhow!(
                    "Screen share failed: {:?}",
                    NSStringExt::to_str(&msg)
                ))
            };
            tx.send(result).ok();
        });
        let block = block.copy();

        let _: () = msg_send![
            class!(SCShareableContent),
            getShareableContentWithCompletionHandler:block
        ];
        rx
    }
}

#[ctor]
unsafe fn build_classes() {
    let mut decl = ClassDecl::new("GPUIStreamDelegate", class!(NSObject)).unwrap();
    unsafe {
        decl.add_method(
            sel!(outputVideoEffectDidStartForStream:),
            output_video_effect_did_start_for_stream as extern "C" fn(&Object, Sel, id),
        );
        decl.add_method(
            sel!(outputVideoEffectDidStopForStream:),
            output_video_effect_did_stop_for_stream as extern "C" fn(&Object, Sel, id),
        );
        decl.add_method(
            sel!(stream:didStopWithError:),
            stream_did_stop_with_error as extern "C" fn(&Object, Sel, id, id),
        );
        DELEGATE_CLASS = decl.register();

        let mut decl = ClassDecl::new("GPUIStreamOutput", class!(NSObject)).unwrap();
        decl.add_method(
            sel!(stream:didOutputSampleBuffer:ofType:),
            stream_did_output_sample_buffer_of_type
                as extern "C" fn(&Object, Sel, id, id, NSInteger),
        );
        decl.add_ivar::<*mut c_void>(FRAME_CALLBACK_IVAR);

        OUTPUT_CLASS = decl.register();
    }
}

extern "C" fn output_video_effect_did_start_for_stream(_this: &Object, _: Sel, _stream: id) {}

extern "C" fn output_video_effect_did_stop_for_stream(_this: &Object, _: Sel, _stream: id) {}

extern "C" fn stream_did_stop_with_error(_this: &Object, _: Sel, _: id, error: id) {
    // 流中途失败（授权被撤、显示器断开等）此前完全静默，帧直接停住且无从排查
    unsafe {
        let desc: id = msg_send![error, localizedDescription];
        let msg = if desc.is_null() {
            "未知错误".to_string()
        } else {
            NSStringExt::to_str(&desc).to_string()
        };
        log::warn!("屏幕捕获流已停止: {msg}");
    }
}

extern "C" fn stream_did_output_sample_buffer_of_type(
    this: &Object,
    _: Sel,
    _stream: id,
    sample_buffer: id,
    buffer_type: NSInteger,
) {
    if buffer_type != SCStreamOutputTypeScreen {
        return;
    }

    unsafe {
        let sample_buffer = sample_buffer as CMSampleBufferRef;
        let sample_buffer = CMSampleBuffer::wrap_under_get_rule(sample_buffer);
        if let Some(buffer) = sample_buffer.image_buffer() {
            let callback: Box<Box<dyn Fn(ScreenCaptureFrame)>> =
                Box::from_raw(*this.get_ivar::<*mut c_void>(FRAME_CALLBACK_IVAR) as *mut _);
            callback(ScreenCaptureFrame(buffer));
            mem::forget(callback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// 屏幕捕获权限未授予时 `get_sources()` 必须返回错误而不是崩溃或永久挂起。
    #[test]
    fn get_sources_handles_tcc_denied_without_panic() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = match futures::executor::block_on(get_sources()) {
                Ok(Ok(sources)) => {
                    let mut ok = !sources.is_empty();
                    for source in sources {
                        ok &= source.metadata().is_ok();
                    }
                    if ok {
                        "sources_ok".to_string()
                    } else {
                        "empty_or_invalid_metadata".to_string()
                    }
                }
                Ok(Err(error)) => format!("tcc_denied: {error}"),
                Err(_) => "channel_dropped".to_string(),
            };
            let _ = done_tx.send(outcome);
        });
        match done_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(outcome) if outcome == "sources_ok" => {}
            Ok(outcome) => eprintln!("屏幕捕获源枚举: {outcome}"),
            Err(_) => panic!("get_sources 超时未返回"),
        }
    }
}
