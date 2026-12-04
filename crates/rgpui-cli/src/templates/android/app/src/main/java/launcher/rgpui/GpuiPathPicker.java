package launcher.rgpui;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Looper;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * SAF 文件/目录选择器：文件复制到应用缓存目录后返回可读实路径；
 * 目录优先映射为可访问的文件系统路径。
 */
public final class GpuiPathPicker extends Activity {
    private static final int PICK_FILES = 9010;
    private static final int PICK_DIR = 9011;
    private static Request pending;
    private Request request;

    private static final class Request {
        final CountDownLatch done = new CountDownLatch(1);
        final boolean multiple;
        final boolean directory;
        String[] paths;
        Exception error;

        Request(boolean multiple, boolean directory) {
            this.multiple = multiple;
            this.directory = directory;
        }

        synchronized void complete(String[] paths, Exception error) {
            if (done.getCount() == 0) return;
            this.paths = paths;
            this.error = error;
            done.countDown();
        }
    }

    /** 只允许 Rust 后台线程调用（UI / 原生事件线程调用会直接死锁）。 */
    public static String[] openFiles(Activity activity, boolean multiple) throws Exception {
        return open(activity, multiple, false);
    }

    /** 选择目录，返回可访问的文件系统路径。 */
    public static String[] openDirectory(Activity activity) throws Exception {
        return open(activity, false, true);
    }

    private static String[] open(Activity activity, boolean multiple, boolean directory) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            throw new IllegalStateException("File prompts must run on a worker thread");
        }
        final Request current = new Request(multiple, directory);
        synchronized (GpuiPathPicker.class) {
            if (pending != null) throw new IllegalStateException("A file picker is already open");
            pending = current;
        }
        try {
            activity.runOnUiThread(() -> {
                try {
                    activity.startActivity(new Intent(activity, GpuiPathPicker.class));
                } catch (Exception error) {
                    current.complete(null, error);
                }
            });
            if (!current.done.await(300, TimeUnit.SECONDS)) {
                throw new IllegalStateException("File picker timed out");
            }
            if (current.error != null) throw current.error;
            return current.paths;
        } finally {
            synchronized (GpuiPathPicker.class) {
                if (pending == current) pending = null;
            }
        }
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        synchronized (GpuiPathPicker.class) { request = pending; }
        if (request == null) { finish(); return; }
        if (state != null) return;
        try {
            Intent intent;
            int code;
            if (request.directory) {
                intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                        | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                        | Intent.FLAG_GRANT_PREFIX_URI_PERMISSION);
                code = PICK_DIR;
            } else {
                intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("*/*");
                intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, request.multiple);
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                code = PICK_FILES;
            }
            startActivityForResult(intent, code);
        } catch (Exception error) {
            request.complete(null, error);
            finish();
        }
    }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (request == null) return;
        if (result != RESULT_OK || data == null) {
            request.complete(null, null);
            finish();
            return;
        }

        if (code == PICK_DIR) {
            Uri uri = data.getData();
            if (uri == null) {
                request.complete(null, null);
                finish();
                return;
            }
            try {
                final int takeFlags = data.getFlags()
                        & (Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                if (takeFlags != 0) {
                    getContentResolver().takePersistableUriPermission(uri, takeFlags);
                }
            } catch (Exception ignored) {
                // 部分 provider 不支持持久化授权，忽略。
            }
            String path = treeUriToPath(uri);
            if (path != null) {
                request.complete(new String[]{path}, null);
            } else {
                request.complete(null, new IOException("无法将目录 URI 映射为文件系统路径: " + uri));
            }
            finish();
            return;
        }

        if (code != PICK_FILES) return;
        ArrayList<Uri> uris = new ArrayList<>();
        if (data.getClipData() != null) {
            for (int i = 0; i < data.getClipData().getItemCount(); i++) {
                Uri uri = data.getClipData().getItemAt(i).getUri();
                if (uri != null) uris.add(uri);
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        new Thread(() -> {
            ArrayList<File> imported = new ArrayList<>();
            try {
                for (Uri uri : uris) imported.add(importFile(uri));
                String[] paths = new String[imported.size()];
                for (int i = 0; i < paths.length; i++) paths[i] = imported.get(i).getAbsolutePath();
                request.complete(paths, null);
            } catch (Exception error) {
                for (File file : imported) {
                    file.delete();
                    File parent = file.getParentFile();
                    if (parent != null) parent.delete();
                }
                request.complete(null, error);
            } finally {
                runOnUiThread(this::finish);
            }
        }, "rgpui-file-import").start();
    }

    private File importFile(Uri uri) throws IOException {
        String name = null;
        try (Cursor cursor = getContentResolver().query(uri,
                new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) name = cursor.getString(0);
        }
        if (name == null || name.isEmpty()) name = uri.getLastPathSegment();
        if (name == null) name = "attachment";
        name = name.replace('/', '_').replace('\\', '_').replace('\0', '_');
        if (name.isEmpty() || name.equals(".") || name.equals("..")) name = "attachment";
        File directory = new File(getCacheDir(), "rgpui-import-" + UUID.randomUUID());
        if (!directory.mkdir()) throw new IOException("Could not create import directory");
        File file = new File(directory, name);
        try (InputStream input = getContentResolver().openInputStream(uri);
             FileOutputStream output = new FileOutputStream(file)) {
            if (input == null) throw new IOException("Could not read selected document");
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) output.write(buffer, 0, count);
        } catch (Exception error) {
            file.delete();
            directory.delete();
            throw error;
        }
        return file;
    }

    /**
     * 将 ACTION_OPEN_DOCUMENT_TREE 返回的 URI 尽量映射为文件系统路径。
     * 支持 primary 存储；其他 provider 可能无法映射。
     */
    private String treeUriToPath(Uri uri) {
        try {
            String docId = DocumentsContract.getTreeDocumentId(uri);
            String[] parts = docId.split(":", 2);
            String type = parts.length > 0 ? parts[0] : "";
            String rel = parts.length > 1 ? parts[1] : "";
            if ("primary".equalsIgnoreCase(type)) {
                File base = Environment.getExternalStorageDirectory();
                File target = rel.isEmpty() ? base : new File(base, rel);
                return target.getAbsolutePath();
            }
            // 部分设备上 "home" 映射到 Documents
            if ("home".equalsIgnoreCase(type)) {
                File docs = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOCUMENTS);
                File target = rel.isEmpty() ? docs : new File(docs, rel);
                return target.getAbsolutePath();
            }
        } catch (Exception ignored) {
        }
        return null;
    }

    @Override protected void onDestroy() {
        if (isFinishing() && request != null) request.complete(null, null);
        super.onDestroy();
    }
}
