package launcher.rgpui;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicIntegerArray;

/**
 * 运行时权限桥接（NativeActivity 侧无 onRequestPermissionsResult 回调）。
 *
 * <p>请求通过透明 Activity {@link RgpuiPermissionActivity} 收集结果；
 * 请求方通常在 native 事件线程，Java 侧用 latch 等待用户选择，native 不阻塞 Java UI 线程。
 */
public final class RgpuiPermissions {
    private static final int STATUS_GRANTED = 0;
    private static final int STATUS_DENIED = 1;
    private static final int STATUS_PERMANENTLY_DENIED = 2;

    // 对话框展示期间若 Activity 被系统回收，latch 可能不会 countDown。
    // 超时兜底，避免 native 线程永久阻塞。
    private static final long REQUEST_TIMEOUT_SECONDS = 300;

    /** 兼容旧系统的权限名归一化（Android 13 媒体权限拆分 / 后台定位）。 */
    private static String normalize(String permission) {
        if (permission == null) return "";
        if (Build.VERSION.SDK_INT < 33) {
            if ("android.permission.READ_MEDIA_IMAGES".equals(permission)
                    || "android.permission.READ_MEDIA_VIDEO".equals(permission)
                    || "android.permission.READ_MEDIA_AUDIO".equals(permission)) {
                return "android.permission.READ_EXTERNAL_STORAGE";
            }
            if ("android.permission.POST_NOTIFICATIONS".equals(permission)) {
                return ""; // API 33 以下无需运行时申请
            }
        }
        if (Build.VERSION.SDK_INT < 29
                && "android.permission.ACCESS_BACKGROUND_LOCATION".equals(permission)) {
            return "android.permission.ACCESS_FINE_LOCATION";
        }
        return permission;
    }

    /** 查询权限（不弹窗）：0=已授权 1=拒绝 2=永久拒绝。 */
    public static int checkPermission(Activity activity, String permission) {
        permission = normalize(permission);
        if (permission == null || permission.isEmpty()) return STATUS_GRANTED;

        if ("android.permission.SYSTEM_ALERT_WINDOW".equals(permission)) {
            if (Build.VERSION.SDK_INT >= 23) {
                return Settings.canDrawOverlays(activity) ? STATUS_GRANTED : STATUS_DENIED;
            }
            return STATUS_GRANTED;
        }
        return activity.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
                ? STATUS_GRANTED : STATUS_DENIED;
    }

    /** 请求单个权限（会弹系统对话框）。返回状态码同 checkPermission。 */
    public static int requestPermission(Activity activity, String permission) {
        permission = normalize(permission);
        if (permission == null || permission.isEmpty()) return STATUS_GRANTED;
        if (checkPermission(activity, permission) == STATUS_GRANTED) return STATUS_GRANTED;

        if ("android.permission.SYSTEM_ALERT_WINDOW".equals(permission)) {
            if (Build.VERSION.SDK_INT >= 23) {
                Intent intent = new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                        Uri.parse("package:" + activity.getPackageName()));
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                activity.runOnUiThread(() -> {
                    try {
                        activity.startActivity(intent);
                    } catch (Exception error) {
                        android.util.Log.e("RgpuiPermissions", "open overlay settings failed", error);
                    }
                });
                // 设置页是异步的，当前只返回即时状态。
                return STATUS_DENIED;
            }
            return STATUS_GRANTED;
        }

        CountDownLatch latch = new CountDownLatch(1);
        synchronized (RgpuiPermissionActivity.class) {
            if (RgpuiPermissionActivity.sLatch != null
                    && RgpuiPermissionActivity.sLatch.getCount() > 0) {
                android.util.Log.w("RgpuiPermissions", "Permission request already pending");
                return STATUS_DENIED;
            }
            RgpuiPermissionActivity.sLatch = latch;
            RgpuiPermissionActivity.sPermissions = new String[]{permission};
            RgpuiPermissionActivity.sResults = new AtomicIntegerArray(1);
            RgpuiPermissionActivity.sResults.set(0, PackageManager.PERMISSION_DENIED);
            RgpuiPermissionActivity.sShouldShowRationale = false;
        }

        Intent intent = new Intent(activity, RgpuiPermissionActivity.class);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        // Activity 启动只能在 UI 线程调用；native 事件线程只负责等待 latch。
        activity.runOnUiThread(() -> {
            try {
                activity.startActivity(intent);
            } catch (Exception error) {
                android.util.Log.e("RgpuiPermissions", "startActivity failed", error);
                RgpuiPermissionActivity.deliverResult();
            }
        });

        boolean completed;
        try {
            completed = latch.await(REQUEST_TIMEOUT_SECONDS, TimeUnit.SECONDS);
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
            return STATUS_DENIED;
        }
        if (!completed) {
            android.util.Log.w("RgpuiPermissions", "Permission request timed out: " + permission);
            return STATUS_DENIED;
        }

        int grantResult = RgpuiPermissionActivity.sResults.get(0);
        if (grantResult == PackageManager.PERMISSION_GRANTED) return STATUS_GRANTED;
        // 由 UI 线程采集；在 native 线程直接读 Activity 会不稳定。
        return RgpuiPermissionActivity.sShouldShowRationale
                ? STATUS_DENIED : STATUS_PERMANENTLY_DENIED;
    }

    /** 是否应向用户解释权限用途（拒绝但未选“不再询问”）。 */
    public static boolean shouldShowRationale(Activity activity, String permission) {
        permission = normalize(permission);
        if (permission == null || permission.isEmpty()) return false;
        return activity.shouldShowRequestPermissionRationale(permission);
    }

    /** 打开应用详情页（用于永久拒绝后手动授权）。 */
    public static boolean openAppSettings(Activity activity) {
        try {
            Intent intent = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS);
            intent.setData(Uri.parse("package:" + activity.getPackageName()));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            activity.runOnUiThread(() -> {
                try {
                    activity.startActivity(intent);
                } catch (Exception error) {
                    android.util.Log.e("RgpuiPermissions", "openAppSettings failed", error);
                }
            });
            return true;
        } catch (Exception error) {
            android.util.Log.e("RgpuiPermissions", "openAppSettings failed", error);
            return false;
        }
    }

    private RgpuiPermissions() {}
}
