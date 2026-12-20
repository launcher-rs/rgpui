package launcher.rgpui;

import android.view.accessibility.AccessibilityManager;
import android.app.Activity;
import android.content.Context;
import android.os.SystemClock;
import android.util.Log;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.PopupWindow;
import android.widget.TextView;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * PlatformView 框架胶水。
 *
 * <p>{@link android.app.NativeActivity} 通过 {@code getWindow().takeSurface()} 把窗口
 * surface 直接交给原生渲染，窗口内的普通 View 没有可绘制 surface，挂到 decorView 上也
 * 看不见。因此每个 PlatformView 用一个独立 {@link PopupWindow} 承载，才能叠在
 * GPUI 画面之上。
 */
public final class RgpuiPlatformViews {
    private static final String TAG = "RgpuiPlatformViews";
    private static final Map<Long, PopupWindow> WINDOWS = new HashMap<>();
    private static final Map<Long, TextView> VIEWS = new HashMap<>();
    private static final Map<Long, float[]> BOUNDS = new HashMap<>();
    private static AccessibilityManager.AccessibilityStateChangeListener a11yListener;

    private RgpuiPlatformViews() {}

    private static int px(Activity activity, float dp) {
        return Math.round(dp * activity.getResources().getDisplayMetrics().density);
    }

    private static void onUi(Activity activity, Runnable task) {
        if (activity.isFinishing()) {
            return;
        }
        activity.runOnUiThread(task);
    }

    /** 建一个 TextView 并用独立 PopupWindow 叠上去；UI 线程同步执行，返回是否成功。 */
    public static boolean addTextView(
            Activity activity,
            long id,
            String text,
            float x,
            float y,
            float w,
            float h,
            int bg,
            int fg) {
        final boolean[] ok = {false};
        final CountDownLatch latch = new CountDownLatch(1);
        onUi(
                activity,
                () -> {
                    try {
                        TextView view = new TextView(activity);
                        view.setText(text == null ? "" : text);
                        view.setTextColor(fg);
                        view.setBackgroundColor(bg);
                        view.setTextSize(16f);
                        view.setGravity(Gravity.CENTER);
                        view.setId((int) id);
                        // 独立 PopupWindow 内的触摸直接由原生 View 消费；外部仍回 Activity。
                        view.setClickable(true);
                        view.setOnClickListener(v -> nativePlatformViewTapped(id));

                        FrameLayout box = new FrameLayout(activity);
                        box.addView(
                                view,
                                new FrameLayout.LayoutParams(
                                        ViewGroup.LayoutParams.MATCH_PARENT,
                                        ViewGroup.LayoutParams.MATCH_PARENT));
                        PopupWindow popup = new PopupWindow(box, px(activity, w), px(activity, h), false);
                        popup.setOutsideTouchable(true);
                        popup.setClippingEnabled(false);
                        popup.showAtLocation(
                                activity.getWindow().getDecorView(),
                                Gravity.TOP | Gravity.START,
                                px(activity, x),
                                px(activity, y));

                        WINDOWS.put(id, popup);
                        VIEWS.put(id, view);
                        BOUNDS.put(id, new float[] {x, y, w, h});
                        ok[0] = true;
                    } catch (Throwable t) {
                        Log.e(TAG, "addTextView failed: " + t, t);
                    } finally {
                        latch.countDown();
                    }
                });
        try {
            latch.await(2, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        return ok[0];
    }

    /** 更新位置尺寸（逻辑像素，Rust 侧已按 scale_factor 换算好）。 */
    public static void setBounds(
            Activity activity, long id, float x, float y, float w, float h) {
        onUi(
                activity,
                () -> {
                    PopupWindow popup = WINDOWS.get(id);
                    if (popup == null) {
                        return;
                    }
                    BOUNDS.put(id, new float[] {x, y, w, h});
                    if (popup.isShowing()) {
                        popup.update(px(activity, x), px(activity, y), px(activity, w), px(activity, h));
                    }
                });
    }

    /** 显隐（进出可视区）。 */
    public static void setVisible(Activity activity, long id, boolean visible) {
        onUi(
                activity,
                () -> {
                    PopupWindow popup = WINDOWS.get(id);
                    if (popup == null) {
                        return;
                    }
                    if (!visible) {
                        popup.dismiss();
                        return;
                    }
                    if (!popup.isShowing()) {
                        float[] b = BOUNDS.get(id);
                        if (b == null) {
                            return;
                        }
                        popup.showAtLocation(
                                activity.getWindow().getDecorView(),
                                Gravity.TOP | Gravity.START,
                                px(activity, b[0]),
                                px(activity, b[1]));
                    }
                });
    }

    /** 层级：每个 PlatformView 是独立窗口，窗口内 z 序调一下即可。 */
    public static void setZ(Activity activity, long id, float z) {
        onUi(
                activity,
                () -> {
                    TextView view = VIEWS.get(id);
                    if (view != null) {
                        view.setZ(z);
                    }
                });
    }

    /** 移除并释放（Drop 时调用）。 */
    public static void remove(Activity activity, long id) {
        onUi(
                activity,
                () -> {
                    PopupWindow popup = WINDOWS.remove(id);
                    if (popup != null) {
                        popup.dismiss();
                    }
                    VIEWS.remove(id);
                    BOUNDS.remove(id);
                });
    }

    /**
     * 兜底触摸转发：正常情况下 PopupWindow 自己的 View 收到触摸；若 NativeActivity
     * 仍拿到事件（例如窗口未显示），这里再补一次 dispatchTouchEvent。
     */
    public static void dispatchTouch(Activity activity, float xDp, float yDp, int action) {
        onUi(
                activity,
                () -> {
                    float density = activity.getResources().getDisplayMetrics().density;
                    float xPx = xDp * density;
                    float yPx = yDp * density;
                    long now = SystemClock.uptimeMillis();
                    for (Map.Entry<Long, TextView> entry : VIEWS.entrySet()) {
                        TextView view = entry.getValue();
                        if (view.getVisibility() != View.VISIBLE) {
                            continue;
                        }
                        MotionEvent event =
                                MotionEvent.obtain(
                                        now,
                                        now,
                                        action,
                                        xPx - view.getLeft(),
                                        yPx - view.getTop(),
                                        0);
                        view.dispatchTouchEvent(event);
                        event.recycle();
                        if (action == MotionEvent.ACTION_UP) {
                            nativePlatformViewTapped(entry.getKey());
                        }
                    }
                });
    }

    /**
     * 把系统无障碍客户端连接状态回传 native。accesskit_android 不会在客户端断开时
     * 通知适配器，native 据此停止/恢复构建树，避免后台无意义重排。
     */
    public static void installA11yClientListener(Activity activity) {
        AccessibilityManager manager =
                (AccessibilityManager) activity.getSystemService(Context.ACCESSIBILITY_SERVICE);
        if (manager == null) {
            return;
        }
        if (a11yListener != null) {
            try {
                manager.removeAccessibilityStateChangeListener(a11yListener);
            } catch (Throwable t) {
                Log.w(TAG, "removeAccessibilityStateChangeListener failed: " + t);
            }
        }
        a11yListener = enabled -> nativeA11yClients(enabled);
        manager.addAccessibilityStateChangeListener(a11yListener);
        nativeA11yClients(manager.isEnabled());
    }

    /** 原生 View 收到点击（UP）时回 Rust，便于日志/状态联动。 */
    public static native void nativePlatformViewTapped(long id);

    /** 无障碍客户端连接状态变化。 */
    public static native void nativeA11yClients(boolean enabled);
}
