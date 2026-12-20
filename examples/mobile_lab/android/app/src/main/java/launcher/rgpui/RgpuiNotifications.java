package launcher.rgpui;

import android.app.Activity;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Build;
import android.util.Log;

/**
 * Android 通知桥接。
 *
 * <p>创建默认通知渠道并发送简单文本通知。Rust 侧通过 JNI 调用。</p>
 */
public final class RgpuiNotifications {
    private static final String CHANNEL_ID = "rgpui_default";
    private static final String CHANNEL_NAME = "Rgpui";
    private static int nextId = 1000;

    private RgpuiNotifications() {}

    /** 发送通知。Android 13+ 需要 POST_NOTIFICATIONS 运行时权限，未授权时静默跳过。 */
    public static void show(Activity activity, String title, String body) {
        if (activity == null) return;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && activity.checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            Log.w("RgpuiNotifications", "POST_NOTIFICATIONS 未授权，跳过通知");
            return;
        }
        NotificationManager manager =
                (NotificationManager) activity.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null) return;

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationChannel channel = new NotificationChannel(
                    CHANNEL_ID,
                    CHANNEL_NAME,
                    NotificationManager.IMPORTANCE_DEFAULT
            );
            manager.createNotificationChannel(channel);
        }

        android.app.Notification.Builder builder;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            builder = new android.app.Notification.Builder(activity, CHANNEL_ID);
        } else {
            builder = new android.app.Notification.Builder(activity);
        }

        int icon = activity.getApplicationInfo().icon;
        if (icon == 0) icon = android.R.drawable.ic_dialog_info;
        builder.setContentTitle(title == null ? "" : title)
                .setContentText(body == null ? "" : body)
                .setSmallIcon(icon)
                .setAutoCancel(true);

        manager.notify(nextId++, builder.build());
    }
}
