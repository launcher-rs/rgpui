package launcher.rgpui;

import android.app.Activity;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Context;
import android.os.Build;

/**
 * Android 通知桥接。
 *
 * <p>创建默认通知渠道并发送简单文本通知。Rust 侧通过 JNI 调用。</p>
 */
public final class GpuiNotifications {
    private static final String CHANNEL_ID = "rgpui_default";
    private static final String CHANNEL_NAME = "Rgpui";
    private static int nextId = 1000;

    private GpuiNotifications() {}

    /** 发送通知。 */
    public static void show(Activity activity, String title, String body) {
        if (activity == null) return;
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
