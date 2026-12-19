package launcher.rgpui;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Environment;
import android.provider.MediaStore;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.concurrent.CountDownLatch;

/**
 * Image/video picker helper for gallery selection and camera capture.
 *
 * <p>All public methods are static and called from Rust via JNI.
 * They block the calling thread until the user completes or cancels the picker.</p>
 */
public final class RgpuiImagePicker {

    /** Source constants matching Rust's ImageSource enum. */
    private static final int SOURCE_GALLERY = 0;
    private static final int SOURCE_CAMERA = 1;

    /** Camera facing constants matching Rust's CameraDevice enum. */
    private static final int CAMERA_REAR = 0;
    private static final int CAMERA_FRONT = 1;

    /**
     * Pick a single image from gallery or camera.
     *
     * @param activity    The current Activity.
     * @param source      0 = gallery, 1 = camera.
     * @param cameraFacing 0 = rear, 1 = front.
     * @return The image URI/path as a string, or null if cancelled.
     */
    public static String pickImage(final Activity activity, int source, int cameraFacing) {
        Intent intent;
        File captureFile = null;
        if (source == SOURCE_CAMERA) {
            intent = new Intent(MediaStore.ACTION_IMAGE_CAPTURE);
            if (cameraFacing == CAMERA_FRONT) {
                intent.putExtra("android.intent.extras.CAMERA_FACING", 1);
                intent.putExtra("android.intent.extras.LENS_FACING_FRONT", 1);
                intent.putExtra("android.intent.extra.USE_FRONT_CAMERA", true);
            }
            try {
                File dir = new File(activity.getCacheDir(), "camera");
                if (!dir.exists()) {
                    //noinspection ResultOfMethodCallIgnored
                    dir.mkdirs();
                }
                captureFile = File.createTempFile("capture_", ".jpg", dir);
                Uri outputUri = androidx.core.content.FileProvider.getUriForFile(
                        activity,
                        activity.getPackageName() + ".fileprovider",
                        captureFile);
                intent.putExtra(MediaStore.EXTRA_OUTPUT, outputUri);
                intent.addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION | Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } catch (Exception e) {
                android.util.Log.e("RgpuiImagePicker", "Failed to prepare camera output", e);
                captureFile = null;
            }
        } else {
            intent = new Intent(Intent.ACTION_PICK, MediaStore.Images.Media.EXTERNAL_CONTENT_URI);
            intent.setType("image/*");
        }

        // 相机不可用（无相机 App / 无硬件）时给出明确提示，而不是静默"没反应"。
        if (source == SOURCE_CAMERA
                && intent.resolveActivity(activity.getPackageManager()) == null) {
            android.util.Log.e("RgpuiImagePicker", "No activity handles ACTION_IMAGE_CAPTURE");
            try {
                android.widget.Toast.makeText(activity, "未找到可用的相机应用",
                        android.widget.Toast.LENGTH_LONG).show();
            } catch (Exception ignored) {
            }
            return null;
        }

        ArrayList<String> result = launchPicker(activity, intent);
        if (captureFile != null) {
            // ACTION_IMAGE_CAPTURE + EXTRA_OUTPUT: result intent 通常无 URI，照片写入 output 文件。
            if (captureFile.exists() && captureFile.length() > 0) {
                return captureFile.getAbsolutePath();
            }
            return null;
        }
        if (result != null && !result.isEmpty()) {
            return materializeToCache(activity, result.get(0));
        }
        return null;
    }

    /**
     * Pick multiple images from the gallery.
     *
     * @param activity The current Activity.
     * @return Array of image URIs, or null if cancelled.
     */
    public static String[] pickMultiImage(final Activity activity) {
        Intent intent = new Intent(Intent.ACTION_PICK, MediaStore.Images.Media.EXTERNAL_CONTENT_URI);
        intent.setType("image/*");
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);

        ArrayList<String> result = launchPicker(activity, intent);
        if (result != null) {
            ArrayList<String> out = new ArrayList<>();
            for (String uri : result) {
                String path = materializeToCache(activity, uri);
                if (path != null) out.add(path);
            }
            return out.toArray(new String[0]);
        }
        return null;
    }

    /**
     * Pick a video from gallery or camera.
     *
     * @param activity    The current Activity.
     * @param source      0 = gallery, 1 = camera.
     * @param cameraFacing 0 = rear, 1 = front.
     * @return The video URI/path as a string, or null if cancelled.
     */
    public static String pickVideo(final Activity activity, int source, int cameraFacing) {
        Intent intent;
        if (source == SOURCE_CAMERA) {
            intent = new Intent(MediaStore.ACTION_VIDEO_CAPTURE);
            if (cameraFacing == CAMERA_FRONT) {
                intent.putExtra("android.intent.extras.CAMERA_FACING", 1);
                intent.putExtra("android.intent.extras.LENS_FACING_FRONT", 1);
                intent.putExtra("android.intent.extra.USE_FRONT_CAMERA", true);
            }
        } else {
            intent = new Intent(Intent.ACTION_PICK, MediaStore.Video.Media.EXTERNAL_CONTENT_URI);
            intent.setType("video/*");
        }

        ArrayList<String> result = launchPicker(activity, intent);
        if (result != null && !result.isEmpty()) {
            return materializeToCache(activity, result.get(0));
        }
        return null;
    }

    // ── Internal ─────────────────────────────────────────────────────────

    private static ArrayList<String> launchPicker(Activity activity, Intent intent) {
        CountDownLatch latch = new CountDownLatch(1);
        RgpuiPickerActivity.sLatch = latch;
        RgpuiPickerActivity.sResult.set(null);
        RgpuiPickerActivity.sPendingIntent = intent;

        Intent proxy = new Intent(activity, RgpuiPickerActivity.class);
        proxy.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        activity.startActivity(proxy);

        try {
            latch.await();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        }

        return RgpuiPickerActivity.sResult.get();
    }

    /** 将 content:// URI 复制到缓存目录，返回本地文件路径；已是本地路径则原样返回。 */
    private static String materializeToCache(Activity activity, String uriStr) {
        if (uriStr == null || uriStr.isEmpty()) return null;
        if (!uriStr.startsWith("content://")) return uriStr;
        try {
            Uri uri = Uri.parse(uriStr);
            String name = queryDisplayName(activity.getContentResolver(), uri);
            if (name == null || name.trim().isEmpty()) name = "picked_" + System.currentTimeMillis();
            name = sanitizeName(name);
            File dir = new File(activity.getCacheDir(), "picker");
            if (!dir.exists()) {
                //noinspection ResultOfMethodCallIgnored
                dir.mkdirs();
            }
            File out = new File(dir, System.currentTimeMillis() + "_" + name);
            try (InputStream in = activity.getContentResolver().openInputStream(uri);
                 FileOutputStream os = new FileOutputStream(out)) {
                if (in == null) return uriStr;
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) >= 0) {
                    os.write(buf, 0, n);
                }
            }
            return out.getAbsolutePath();
        } catch (Exception e) {
            android.util.Log.e("RgpuiImagePicker", "Failed to materialize uri: " + uriStr, e);
            return uriStr;
        }
    }

    private static String queryDisplayName(ContentResolver resolver, Uri uri) {
        Cursor cursor = null;
        try {
            cursor = resolver.query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null);
            if (cursor != null && cursor.moveToFirst()) {
                int idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) return cursor.getString(idx);
            }
        } catch (Exception ignored) {
        } finally {
            if (cursor != null) cursor.close();
        }
        return null;
    }

    private static String sanitizeName(String name) {
        String out = name.replaceAll("[\\\\/:*?\"<>|]", "_").trim();
        if (out.isEmpty()) return "picked";
        if (out.length() > 120) {
            String ext = "";
            int dot = out.lastIndexOf('.');
            if (dot > 0 && dot >= out.length() - 16) {
                ext = out.substring(dot);
                out = out.substring(0, Math.min(dot, 120 - ext.length()));
            } else {
                out = out.substring(0, 120);
            }
            out = out + ext;
        }
        return out;
    }

    private RgpuiImagePicker() {}
}
