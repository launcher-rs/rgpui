package launcher.rgpui;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Bundle;
import android.provider.MediaStore;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Transparent helper Activity that handles startActivityForResult calls.
 *
 * <p>NativeActivity cannot easily receive activity results, so this lightweight
 * transparent Activity is used as a proxy. It launches the requested intent,
 * captures the result, stores it in a static field, and finishes itself.</p>
 *
 * <p>Handles process death: when Android kills the process while the system
 * picker is in the foreground, this Activity is recreated from savedInstanceState.
 * The picker result is saved to SharedPreferences so it can be retrieved after
 * the app fully restarts.</p>
 *
 * <p>Called from Rust via JNI through RgpuiFilePicker / RgpuiImagePicker.</p>
 */
public class RgpuiPickerActivity extends Activity {

    private static final int REQUEST_CODE = 9001;
    private static final String KEY_WAITING = "gpui_waiting_for_result";
    static final String PREFS_NAME = "gpui_picker_prefs";
    static final String PREF_PENDING_RESULT = "pending_result";
    static final String PREF_HAS_PENDING = "has_pending_result";

    /**
     * Intent extra: 把选择的 content:// 文档导入应用缓存后返回文件系统实路径。
     * 图片选择器必须带此标记：Rust 侧 build_chat_attachment_from_path 依赖文件
     * 扩展名识别图片类型，content:// URI 的最后一段是数字 ID（无扩展名），会
     * 被误判为“文件”。文件选择器（保存/目录）不能带，它们需要原始 URI 写回。
     */
    static final String EXTRA_IMPORT_TO_CACHE = "rgpui_import_to_cache";
    /** Intent extra: 相机 EXTRA_OUTPUT 指向的缓存文件绝对路径。 */
    static final String EXTRA_CAMERA_OUTPUT = "rgpui_camera_output";

    /** Latch that the calling thread waits on. */
    static CountDownLatch sLatch;
    /** Result URIs from the picker. Null means cancelled. */
    static AtomicReference<ArrayList<String>> sResult = new AtomicReference<>(null);
    /** The intent to launch. Set before starting this Activity. */
    static Intent sPendingIntent;

    /** Whether we are waiting for an onActivityResult callback. */
    private boolean mWaitingForResult = false;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        if (savedInstanceState != null && savedInstanceState.getBoolean(KEY_WAITING, false)) {
            // Process was killed while the system picker was showing.
            // The system will recreate us and deliver the picker result via
            // onActivityResult. Just wait for it — don't try to launch again.
            android.util.Log.i("RgpuiPicker", "Recreated after process death, waiting for result");
            mWaitingForResult = true;
            return;
        }

        if (sPendingIntent != null) {
            try {
                mWaitingForResult = true;
                startActivityForResult(sPendingIntent, REQUEST_CODE);
            } catch (Exception e) {
                android.util.Log.e("RgpuiPicker", "Failed to start picker intent", e);
                mWaitingForResult = false;
                deliverResult(null);
                finish();
            }
        } else {
            deliverResult(null);
            finish();
        }
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(KEY_WAITING, mWaitingForResult);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        mWaitingForResult = false;

        Intent source = sPendingIntent;
        if (requestCode != REQUEST_CODE || resultCode != RESULT_OK) {
            deliverResult(null);
            finish();
            return;
        }

        boolean importToCache = source != null
                && source.getBooleanExtra(EXTRA_IMPORT_TO_CACHE, false);
        String cameraOutput = source == null ? null : source.getStringExtra(EXTRA_CAMERA_OUTPUT);

        // 相机：优先返回 EXTRA_OUTPUT 已写入的缓存文件（全尺寸、带 .jpg 扩展名）。
        // 部分 OEM 相机忽略 EXTRA_OUTPUT 只回缩略图，此时落盘缩略图兜底。
        if (cameraOutput != null) {
            final String output = cameraOutput;
            new Thread(() -> {
                ArrayList<String> result = null;
                File photo = new File(output);
                if (photo.exists() && photo.length() > 0) {
                    result = new ArrayList<>();
                    result.add(photo.getAbsolutePath());
                } else if (data != null && data.getExtras() != null) {
                    Object thumb = data.getExtras().get("data");
                    if (thumb instanceof Bitmap) {
                        File cached = saveBitmapToCache((Bitmap) thumb);
                        if (cached != null) {
                            result = new ArrayList<>();
                            result.add(cached.getAbsolutePath());
                        }
                    }
                }
                deliverResult(result);
                runOnUiThread(this::finish);
            }, "rgpui-camera-result").start();
            return;
        }

        ArrayList<String> uris = data == null ? null : extractUris(data);
        if (!importToCache || uris == null || uris.isEmpty()) {
            deliverResult(uris);
            finish();
            return;
        }

        // 相册选择：content:// URI 导入缓存，保留真实文件名与扩展名。
        // 必须在后台线程读 ContentResolver，主线程做会触发 StrictMode 卡顿。
        final ArrayList<String> sourceUris = uris;
        new Thread(() -> {
            ArrayList<String> paths = new ArrayList<>();
            for (String uriString : sourceUris) {
                File imported = importToCache(Uri.parse(uriString));
                if (imported != null) paths.add(imported.getAbsolutePath());
            }
            deliverResult(paths.isEmpty() ? null : paths);
            runOnUiThread(this::finish);
        }, "rgpui-image-import").start();
    }

    @Override
    public void onBackPressed() {
        mWaitingForResult = false;
        deliverResult(null);
        super.onBackPressed();
    }

    /**
     * Deliver the result to the waiting Rust thread, or save to SharedPreferences
     * if the process was recreated (sLatch is null).
     */
    private void deliverResult(ArrayList<String> uris) {
        if (sLatch != null) {
            // Normal path: Rust thread is waiting on the latch.
            sResult.set(uris);
            sLatch.countDown();
        } else {
            // Process death recovery: save to SharedPreferences for later retrieval.
            android.util.Log.i("RgpuiPicker", "No latch (process death recovery), saving to prefs");
            savePendingResult(uris);
        }
    }

    /**
     * Extract URIs from the picker result intent.
     */
    private static ArrayList<String> extractUris(Intent data) {
        ArrayList<String> uris = new ArrayList<>();
        if (data.getClipData() != null) {
            int count = data.getClipData().getItemCount();
            for (int i = 0; i < count; i++) {
                Uri uri = data.getClipData().getItemAt(i).getUri();
                if (uri != null) {
                    uris.add(uri.toString());
                }
            }
        } else if (data.getData() != null) {
            uris.add(data.getData().toString());
        }
        return uris;
    }

    /**
     * 把 content:// 文档复制到应用缓存目录，返回可读的实路径文件。
     * 保留 provider 报告的真实文件名（含扩展名），使 Rust 侧能正确识别图片类型。
     * 失败返回 null，由调用方按“取消”处理。
     */
    private File importToCache(Uri uri) {
        String name = null;
        try (Cursor cursor = getContentResolver().query(
                uri, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
        } catch (Exception ignored) {
            // 部分 provider 不支持 DISPLAY_NAME 查询，回退用 URI 末段。
        }
        if (name == null || name.isEmpty()) name = uri.getLastPathSegment();
        if (name == null || name.isEmpty()) name = "image";
        name = name.replace('/', '_').replace('\\', '_').replace('\0', '_');
        // 相机/截图 URI 末段可能是纯数字 ID，补 jpg 扩展名，使 Rust 侧能识别为图片。
        if (!name.contains(".")) name = name + ".jpg";

        File dir = new File(getCacheDir(), "rgpui-image-" + UUID.randomUUID());
        if (!dir.mkdirs()) return null;
        File dest = new File(dir, name);
        try (InputStream input = getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(dest)) {
            if (input == null) throw new IOException("Could not read selected image");
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) out.write(buffer, 0, count);
            return dest;
        } catch (Exception error) {
            android.util.Log.e("RgpuiPicker", "导入图片到缓存失败", error);
            dest.delete();
            dir.delete();
            return null;
        }
    }

    /**
     * 把相机返回的缩略图 Bitmap 落盘到缓存，作为忽略 EXTRA_OUTPUT 的兜底。
     */
    private File saveBitmapToCache(Bitmap bitmap) {
        File dir = new File(getCacheDir(), "rgpui-image-" + UUID.randomUUID());
        if (!dir.mkdirs()) return null;
        File dest = new File(dir, "camera-thumb.jpg");
        try (FileOutputStream out = new FileOutputStream(dest)) {
            bitmap.compress(Bitmap.CompressFormat.JPEG, 92, out);
            return dest;
        } catch (Exception error) {
            android.util.Log.e("RgpuiPicker", "保存相机缩略图失败", error);
            dest.delete();
            dir.delete();
            return null;
        }
    }

    /**
     * Save picker result to SharedPreferences so it survives process death.
     */
    private void savePendingResult(ArrayList<String> uris) {
        SharedPreferences prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
        SharedPreferences.Editor editor = prefs.edit();
        if (uris != null && !uris.isEmpty()) {
            // Join with \n separator — URIs don't contain newlines.
            StringBuilder sb = new StringBuilder();
            for (int i = 0; i < uris.size(); i++) {
                if (i > 0) sb.append('\n');
                sb.append(uris.get(i));
            }
            editor.putBoolean(PREF_HAS_PENDING, true);
            editor.putString(PREF_PENDING_RESULT, sb.toString());
        } else {
            editor.putBoolean(PREF_HAS_PENDING, false);
            editor.remove(PREF_PENDING_RESULT);
        }
        editor.apply();
    }

    // ── Static helpers for Rust JNI access ──────────────────────────────

    /**
     * Check if there is a pending picker result from a previous process death.
     * Called from Rust via JNI.
     *
     * @param activity The current Activity context.
     * @return Array of URI strings, or null if no pending result.
     */
    public static String[] getPendingResult(Activity activity) {
        SharedPreferences prefs = activity.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
        if (!prefs.getBoolean(PREF_HAS_PENDING, false)) {
            return null;
        }
        String result = prefs.getString(PREF_PENDING_RESULT, null);
        // Clear the pending result.
        prefs.edit()
            .putBoolean(PREF_HAS_PENDING, false)
            .remove(PREF_PENDING_RESULT)
            .apply();

        if (result == null || result.isEmpty()) {
            return null;
        }
        return result.split("\n");
    }

    /**
     * Clear any pending picker result.
     * Called from Rust via JNI.
     */
    public static void clearPendingResult(Activity activity) {
        activity.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(PREF_HAS_PENDING, false)
            .remove(PREF_PENDING_RESULT)
            .apply();
    }
}
