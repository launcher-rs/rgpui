package launcher.rgpui;

import android.app.Activity;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.PopupWindow;
import android.widget.TextView;

/**
 * Android 冷启动页。
 *
 * <p>NativeActivity 把窗口 surface 直接交给原生渲染，普通 View 挂到 decorView 上看不见；
 * 因此启动页用独立 PopupWindow 叠在 surface 之上。主题 windowBackground 负责更早的
 * 系统窗口阶段，本页负责 `.so` 加载 / 字体预热期间；首帧真正 present 后由 native
 * 侧置位，Java 轮询到就撤掉，避免露出未绘制的黑色 surface。
 */
public final class RgpuiSplash {
    private static final String TAG = "RgpuiSplash";
    /** 由 rgpui.toml 的 [android] splash 注入；false 时 show() 直接跳过，启动更快。 */
    private static final boolean ENABLED = __RGPUI_SPLASH_ENABLED__;
    private static final long POLL_MS = 50L;
    private static final long MIN_SHOW_MS = 800L;

    private static PopupWindow popup;
    private static Handler handler;
    private static Runnable poll;

    private RgpuiSplash() {}

    /** 显示启动页；splash 关闭时为空操作，首帧直接呈现。 */
    public static void show(Activity activity) {
        if (!ENABLED) {
            return;
        }
        hide();
        try {
            nativeSplashShown();
        } catch (Throwable t) {
            Log.w(TAG, "重置启动页标记失败: " + t);
        }
        activity.getWindow().getDecorView().post(() -> {
            if (activity.isFinishing() || activity.isDestroyed()) {
                return;
            }
            try {
                int iconSize = dp(activity, 88f);
                int iconPadding = dp(activity, 18f);

                LinearLayout root = new LinearLayout(activity);
                root.setOrientation(LinearLayout.VERTICAL);
                root.setGravity(Gravity.CENTER);
                root.setBackgroundColor(0xFFFFFFFF);

                FrameLayout iconBox = new FrameLayout(activity);
                GradientDrawable circle = new GradientDrawable();
                circle.setShape(GradientDrawable.OVAL);
                circle.setColor(0xFF101418);
                iconBox.setBackground(circle);

                ImageView icon = new ImageView(activity);
                Drawable appIcon = activity.getPackageManager()
                        .getApplicationIcon(activity.getApplicationInfo());
                icon.setImageDrawable(appIcon);
                icon.setScaleType(ImageView.ScaleType.FIT_CENTER);
                icon.setPadding(iconPadding, iconPadding, iconPadding, iconPadding);
                iconBox.addView(icon, new FrameLayout.LayoutParams(iconSize, iconSize));

                LinearLayout.LayoutParams iconParams =
                        new LinearLayout.LayoutParams(iconSize, iconSize);
                iconParams.bottomMargin = dp(activity, 20f);
                root.addView(iconBox, iconParams);

                TextView title = new TextView(activity);
                CharSequence label = activity.getTitle();
                title.setText(label == null ? "Rgpui" : label);
                title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22f);
                title.setTextColor(0xFF101418);
                title.setTypeface(Typeface.DEFAULT_BOLD);
                title.setGravity(Gravity.CENTER);
                root.addView(title, new LinearLayout.LayoutParams(
                        ViewGroup.LayoutParams.WRAP_CONTENT,
                        ViewGroup.LayoutParams.WRAP_CONTENT));

                TextView status = new TextView(activity);
                status.setText("正在启动…");
                status.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f);
                status.setTextColor(0xFF667085);
                status.setGravity(Gravity.CENTER);
                LinearLayout.LayoutParams statusParams =
                        new LinearLayout.LayoutParams(
                                ViewGroup.LayoutParams.WRAP_CONTENT,
                                ViewGroup.LayoutParams.WRAP_CONTENT);
                statusParams.topMargin = dp(activity, 8f);
                root.addView(status, statusParams);

                PopupWindow window = new PopupWindow(
                        root,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        false);
                window.setFocusable(false);
                window.setOutsideTouchable(false);
                window.setClippingEnabled(false);
                window.showAtLocation(activity.getWindow().getDecorView(), Gravity.CENTER, 0, 0);

                popup = window;
                final long shownAt = SystemClock.uptimeMillis();
                Log.i(TAG, "启动页显示");
                handler = new Handler(Looper.getMainLooper());
                poll = new Runnable() {
                    @Override
                    public void run() {
                        long shown = SystemClock.uptimeMillis() - shownAt;
                        if (nativeFirstFramePresented() && shown >= MIN_SHOW_MS) {
                            hide();
                        } else if (handler != null) {
                            handler.postDelayed(this, POLL_MS);
                        }
                    }
                };
                handler.postDelayed(poll, POLL_MS);
            } catch (Throwable t) {
                Log.e(TAG, "启动页显示失败: " + t, t);
            }
        });
    }

    /** 撤掉启动页；幂等。 */
    public static void hide() {
        if (handler != null && poll != null) {
            handler.removeCallbacks(poll);
        }
        handler = null;
        poll = null;
        PopupWindow window = popup;
        popup = null;
        if (window != null) {
            Log.i(TAG, "启动页撤下");
            try {
                window.dismiss();
            } catch (Throwable ignored) {
                // Activity 已销毁时 dismiss 可能抛 WindowLeaked，忽略即可。
            }
        }
    }

    private static int dp(Activity activity, float value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }

    private static native void nativeSplashShown();

    private static native boolean nativeFirstFramePresented();
}
