package launcher.rgpui;

import android.app.NativeActivity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Rect;
import android.os.BatteryManager;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.inputmethod.InputMethodManager;

/**
 * 带输入法的 NativeActivity：挂载 {@link RgpuiInputView} 提供组合串通道。
 *
 * <p>包名固定 `launcher.rgpui`（与应用 `applicationId` 无关），Rust 侧 JNI 入口
 * 按此包名拼接（见 `rgpui-android/src/ime.rs`）。注意：`onCreateInputConnection`
 * 是 `View` 的方法，Activity 本身没有——连接必须由聚焦的 View 提供，
 * 这里复用一个 1px 的 {@link RgpuiInputView}（Godot/SDL 同款思路）。
 */
public class RgpuiInputActivity extends NativeActivity {
    static {
        // framework 经 loadNativeCode 直载 .so，不走 ClassLoader 登记，
        // JNI 按名解析看不见符号；这里再 load 一次（已加载只做登记，不重复映射）。
        System.loadLibrary("__RGPUI_LIB_NAME__");
    }

    private RgpuiInputView inputView;
    private ViewTreeObserver.OnGlobalLayoutListener keyboardLayoutListener;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // 冷启动页：主题背景覆盖窗口创建到 onCreate 的空隙，PopupWindow 覆盖 .so
        // 加载与首帧绘制期；首帧 present 后 native 置位，RgpuiSplash 自动撤掉。
        RgpuiSplash.show(this);
        // 软键盘显隐没有直接回调；用可见区域高度差估算，回传 Rust 供返回键判断。
        View decor = getWindow().getDecorView();
        keyboardLayoutListener =
                () -> {
                    Rect frame = new Rect();
                    decor.getWindowVisibleDisplayFrame(frame);
                    int heightDiff = decor.getHeight() - frame.height();
                    float density = getResources().getDisplayMetrics().density;
                    // 状态栏+导航栏也会产生高度差（Note8 等机型约 72dp），不能当键盘；键盘通常 > 120dp。
                    float heightDp = heightDiff / density;
                    if (heightDp < 120f) {
                        heightDp = 0f;
                    }
                    nativeKeyboardHeight(heightDp);
                };
        decor.getViewTreeObserver().addOnGlobalLayoutListener(keyboardLayoutListener);
    }

    @Override
    protected void onDestroy() {
        if (keyboardLayoutListener != null) {
            View decor = getWindow().getDecorView();
            decor.getViewTreeObserver().removeOnGlobalLayoutListener(keyboardLayoutListener);
            keyboardLayoutListener = null;
        }
        RgpuiSplash.hideFor(this);
        super.onDestroy();
    }

    @Override
    protected void onStop() {
        // 启动期间切走（如按 Home）时撤掉启动页，避免浮层停在别的界面之上。
        RgpuiSplash.hideFor(this);
        super.onStop();
    }

    /** 电池广播接收器：电量/充电状态一变就推 Rust（界面实时刷新）。 */
    private final BroadcastReceiver batteryReceiver =
            new BroadcastReceiver() {
                @Override
                public void onReceive(Context context, Intent intent) {
                    int level =
                            intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
                    int scale =
                            intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1);
                    int status =
                            intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1);
                    nativeBatteryChanged(level, scale, status);
                }
            };

    @Override
    protected void onResume() {
        super.onResume();
        // 粘性广播：注册即回最后一次状态，之后有变再推。
        registerReceiver(
                batteryReceiver, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
    }

    @Override
    protected void onPause() {
        unregisterReceiver(batteryReceiver);
        super.onPause();
    }

    /** 取输入视图（没有就挂一个 1px 的到 content，不挡 GL 渲染）。 */
    private RgpuiInputView ensureInputView() {
        if (inputView == null) {
            inputView = new RgpuiInputView(this);
            ViewGroup content =
                    (ViewGroup)
                            getWindow()
                                    .getDecorView()
                                    .findViewById(android.R.id.content);
            content.addView(
                    inputView,
                    new ViewGroup.LayoutParams(1, 1));
        }
        return inputView;
    }

    /** 弹软键盘（Rust 侧调；切 UI 线程跑 View 操作）。 */
    public void showKeyboard() {
        runOnUiThread(
                () -> {
                    RgpuiInputView view = ensureInputView();
                    view.requestFocus();
                    InputMethodManager imm =
                            (InputMethodManager)
                                    getSystemService(Context.INPUT_METHOD_SERVICE);
                    if (imm != null) {
                        imm.showSoftInput(view, 0);
                    }
                });
    }

    /** 收软键盘（Rust 侧调；切 UI 线程跑 View 操作）。 */
    public void hideKeyboard() {
        runOnUiThread(
                () -> {
                    RgpuiInputView view = ensureInputView();
                    InputMethodManager imm =
                            (InputMethodManager)
                                    getSystemService(Context.INPUT_METHOD_SERVICE);
                    if (imm != null) {
                        imm.hideSoftInputFromWindow(view.getWindowToken(), 0);
                    }
                    view.clearFocus();
                    // 不在这里直接回传 0：切焦点时 hide/show 会连续发生，提前清零会与
                    // 仍在显示的输入法竞态（界面误判键盘已收起）。高度由
                    // keyboardLayoutListener 按真实布局变化回传。
                });
    }

    /**
     * 退出应用：结束当前 Activity 并从最近任务移除。
     *
     * <p>Rust 侧 `cx.quit()`（菜单退出 / 关闭最后一个窗口）由框架经 JNI 调用本方法
     * （`rgpui_android::bridge::finish_activity`），在 UI 线程执行。
     * `launchMode="singleTask"` 下只退出事件循环不会销毁 Activity，用户再点桌面图标
     * 仍会回到旧实例和旧页面，所以退出必须走这里。
     */
    public void exitApp() {
        runOnUiThread(
                () -> {
                    finishAndRemoveTask();
                });
    }

    private static native void nativeBatteryChanged(int level, int scale, int status);

    /** 软键盘高度（逻辑 dp，0 表示收起）。 */
    private static native void nativeKeyboardHeight(float heightDp);
}
