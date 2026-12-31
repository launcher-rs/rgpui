package launcher.rgpui;

import android.app.Activity;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.PopupWindow;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.Locale;

/**
 * Android 冷启动页。
 *
 * <p>NativeActivity 把窗口 surface 直接交给原生渲染，普通 View 挂到 decorView 上看不见；
 * 因此启动页用独立 PopupWindow 叠在 surface 之上。主题 windowBackground 负责更早的
 * 系统窗口阶段，本页负责 `.so` 加载 / 字体预热 / GPU 渲染器初始化期间（NativeActivity
 * 的 surface 在首帧前是黑的）；首帧真正 present 后由 native 侧置位，Java 轮询到即淡出。
 *
 * <p>底色优先级：{@link #setBackgroundColor} 持久化的主题色（应用切换主题时经
 * `rgpui_android::set_splash_background` 写入）→ 资源 `@color/splash_background`
 * （可用 `values-night` 覆写）→ 白色。前景文字、状态文字与加载动画按底色明暗自动取色。
 */
public final class RgpuiSplash {
    private static final String TAG = "RgpuiSplash";
    /** 由 rgpui.toml 的 [android] splash 注入；false 时 show() 直接跳过。 */
    private static final boolean ENABLED = __RGPUI_SPLASH_ENABLED__;
    private static final long POLL_MS = 16L;
    private static final long FADE_MS = 180L;
    /** 兜底：极端情况下一直没收到首帧标记也要撤掉，不能永远挡着界面。 */
    private static final long MAX_SHOW_MS = 15000L;
    private static final String PREFS_NAME = "rgpui_splash";
    private static final String KEY_BACKGROUND = "background";

    private static PopupWindow popup;
    private static Handler handler;
    private static Runnable poll;
    private static View root;
    private static Activity owner;
    private static Activity pendingOwner;
    private static long shownAt;
    private static boolean fading;
    /** 0 表示尚未指定，走资源/默认白色；否则为应用写入的主题背景色。 */
    private static int overrideBackground = 0;
    private static boolean overrideLoaded = false;

    private RgpuiSplash() {}

    /**
     * 设置启动页背景色（0xAARRGGBB / 0xRRGGBB），并持久化供下次冷启动使用。
     * 应用切换主题时调用；不调用则使用资源 `@color/splash_background`。
     */
    public static void setBackgroundColor(Activity activity, int color) {
        int opaque = color | 0xFF000000;
        overrideBackground = opaque;
        overrideLoaded = true;
        try {
            activity.getApplicationContext()
                    .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    .edit()
                    .putInt(KEY_BACKGROUND, opaque)
                    .apply();
        } catch (Throwable t) {
            Log.w(TAG, "保存启动页背景色失败: " + t);
        }
    }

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
        // onCreate 阶段 decorView 还没挂到 WindowManager，直接 showAtLocation 会抛
        // BadTokenException；等挂载后的第一次消息再弹，并用 pendingOwner 让中途
        // hide/hideFor 能取消这次延迟展示。
        pendingOwner = activity;
        activity.getWindow().getDecorView().post(() -> {
            if (pendingOwner != activity) {
                return;
            }
            pendingOwner = null;
            if (activity.isFinishing() || activity.isDestroyed()) {
                return;
            }
            try {
                // 首帧已经出来就不必再弹，避免热启动时多闪一层。
                if (nativeFirstFramePresented()) {
                    return;
                }
                showInternal(activity);
            } catch (Throwable t) {
                Log.e(TAG, "启动页显示失败: " + t, t);
            }
        });
    }

    private static void showInternal(Activity activity) {
        int background = resolveBackground(activity);
        boolean light = isLightColor(background);
        int titleColor = light ? 0xFF16181A : 0xFFF1F3F5;
        int subtitleColor = light ? 0xFF667085 : 0xFF9AA3AD;

        LinearLayout content = new LinearLayout(activity);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setGravity(Gravity.CENTER);
        content.setBackgroundColor(background);

        int iconSize = dp(activity, 92f);
        ImageView icon = new ImageView(activity);
        Drawable appIcon = activity.getPackageManager()
                .getApplicationIcon(activity.getApplicationInfo());
        icon.setImageDrawable(appIcon);
        icon.setScaleType(ImageView.ScaleType.FIT_CENTER);
        content.addView(icon, new LinearLayout.LayoutParams(iconSize, iconSize));

        TextView title = new TextView(activity);
        CharSequence label = activity.getApplicationInfo().loadLabel(
                activity.getPackageManager());
        title.setText(label == null || label.length() == 0 ? "Rgpui" : label);
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 24f);
        title.setTextColor(titleColor);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        title.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT);
        titleParams.topMargin = dp(activity, 20f);
        content.addView(title, titleParams);

        TextView status = new TextView(activity);
        boolean chinese = Locale.getDefault().getLanguage().startsWith("zh");
        status.setText(chinese ? "正在启动…" : "Starting…");
        status.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f);
        status.setTextColor(subtitleColor);
        status.setGravity(Gravity.CENTER);
        LinearLayout.LayoutParams statusParams = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT);
        statusParams.topMargin = dp(activity, 6f);
        content.addView(status, statusParams);

        ProgressBar progress = new ProgressBar(
                activity, null, android.R.attr.progressBarStyleSmall);
        progress.setIndeterminate(true);
        progress.setIndeterminateTintList(ColorStateList.valueOf(titleColor));
        int progressSize = dp(activity, 22f);
        LinearLayout.LayoutParams progressParams = new LinearLayout.LayoutParams(
                progressSize, progressSize);
        progressParams.topMargin = dp(activity, 22f);
        content.addView(progress, progressParams);

        PopupWindow window = new PopupWindow(
                content,
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
                false);
        window.setFocusable(false);
        window.setOutsideTouchable(false);
        window.setClippingEnabled(false);
        window.setBackgroundDrawable(new ColorDrawable(background));
        window.showAtLocation(activity.getWindow().getDecorView(), Gravity.CENTER, 0, 0);

        popup = window;
        root = content;
        owner = activity;
        shownAt = SystemClock.uptimeMillis();
        fading = false;
        Log.i(TAG, "启动页显示");
        handler = new Handler(Looper.getMainLooper());
        poll = new Runnable() {
            @Override
            public void run() {
                Handler current = handler;
                if (current == null || popup == null) {
                    return;
                }
                long elapsed = SystemClock.uptimeMillis() - shownAt;
                boolean ready;
                try {
                    ready = nativeFirstFramePresented();
                } catch (Throwable t) {
                    ready = elapsed >= 1500L;
                }
                if (ready || elapsed >= MAX_SHOW_MS) {
                    fadeOutAndDismiss();
                } else {
                    current.postDelayed(this, POLL_MS);
                }
            }
        };
        handler.postDelayed(poll, POLL_MS);
    }

    /** 首帧已出：淡出后撤掉启动页。 */
    private static void fadeOutAndDismiss() {
        if (fading) {
            return;
        }
        fading = true;
        final View view = root;
        if (view == null || popup == null) {
            hide();
            return;
        }
        view.animate()
                .alpha(0f)
                .setDuration(FADE_MS)
                .withEndAction(RgpuiSplash::hide)
                .start();
    }

    /** 撤掉启动页；幂等。 */
    public static void hide() {
        if (handler != null && poll != null) {
            handler.removeCallbacks(poll);
        }
        handler = null;
        poll = null;
        fading = false;
        root = null;
        owner = null;
        pendingOwner = null;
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

    /** 只撤掉属于指定 Activity 的启动页（含等待 decorView 挂载的延迟展示）。 */
    public static void hideFor(Activity activity) {
        if (owner == activity || pendingOwner == activity) {
            hide();
        }
    }

    private static int resolveBackground(Activity activity) {
        if (!overrideLoaded) {
            overrideLoaded = true;
            try {
                SharedPreferences prefs = activity.getSharedPreferences(
                        PREFS_NAME, Context.MODE_PRIVATE);
                overrideBackground = prefs.getInt(KEY_BACKGROUND, 0);
            } catch (Throwable t) {
                Log.w(TAG, "读取启动页背景色失败: " + t);
            }
        }
        if (overrideBackground != 0) {
            return overrideBackground;
        }
        try {
            int id = activity.getResources().getIdentifier(
                    "splash_background", "color", activity.getPackageName());
            if (id != 0) {
                return activity.getResources().getColor(id) | 0xFF000000;
            }
        } catch (Throwable t) {
            Log.w(TAG, "读取 splash_background 失败: " + t);
        }
        return 0xFFFFFFFF;
    }

    private static boolean isLightColor(int color) {
        double luminance = (0.299 * Color.red(color)
                + 0.587 * Color.green(color)
                + 0.114 * Color.blue(color)) / 255.0;
        return luminance >= 0.5;
    }

    private static int dp(Activity activity, float value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }

    private static native void nativeSplashShown();

    private static native boolean nativeFirstFramePresented();
}
