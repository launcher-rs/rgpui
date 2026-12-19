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
public final class RgpuiPathPicker extends Activity {
    private static final int PICK_FILES = 9010;
    private static final int PICK_DIR = 9011;
    private static final int PICK_CREATE = 9012;
    private static Request pending;
    private Request request;

    private static final class Request {
        final CountDownLatch done = new CountDownLatch(1);
        final boolean multiple;
        final boolean directory;
        final boolean create;
        final String suggestedName;
        final String mimeType;
        String[] paths;
        Exception error;

        Request(boolean multiple, boolean directory, boolean create, String suggestedName, String mimeType) {
            this.multiple = multiple;
            this.directory = directory;
            this.create = create;
            this.suggestedName = suggestedName;
            this.mimeType = mimeType;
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
        return open(activity, multiple, false, false, null, null);
    }

    /** 选择目录，返回可访问的文件系统路径。 */
    public static String[] openDirectory(Activity activity) throws Exception {
        return open(activity, false, true, false, null, null);
    }

    /** 创建文档（ACTION_CREATE_DOCUMENT），返回 content:// URI 字符串。 */
    public static String createDocument(Activity activity, String suggestedName, String mimeType) throws Exception {
        String[] result = open(activity, false, false, true, suggestedName == null ? "export.bin" : suggestedName, mimeType);
        if (result == null || result.length == 0) return null;
        return result[0];
    }

    /** 查询 SAF 文档的真实显示名（用户在系统另存框里输入的名字）。 */
    public static String displayName(Activity activity, String uriString) {
        try {
            Uri uri = Uri.parse(uriString);
            Cursor cursor = activity.getContentResolver().query(
                    uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null);
            if (cursor != null) {
                try {
                    int index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                    if (index >= 0 && cursor.moveToFirst()) {
                        String name = cursor.getString(index);
                        if (name != null && !name.isEmpty()) return name;
                    }
                } finally {
                    cursor.close();
                }
            }
        } catch (Exception ignored) {
            // provider 不支持 DISPLAY_NAME 时从 URI 末段兜底。
        }
        String last = Uri.parse(uriString).getLastPathSegment();
        if (last == null || last.isEmpty()) return null;
        try {
            String decoded = java.net.URLDecoder.decode(last, "UTF-8");
            int cut = Math.max(decoded.lastIndexOf(':'), decoded.lastIndexOf('/'));
            String name = decoded.substring(cut + 1);
            return name.isEmpty() ? null : name;
        } catch (Exception ignored) {
            return last;
        }
    }

    private static String[] open(Activity activity, boolean multiple, boolean directory, boolean create, String suggestedName, String mimeType) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            throw new IllegalStateException("File prompts must run on a worker thread");
        }
        final Request current = new Request(multiple, directory, create, suggestedName, mimeType);
        synchronized (RgpuiPathPicker.class) {
            if (pending != null) throw new IllegalStateException("A file picker is already open");
            pending = current;
        }
        try {
            activity.runOnUiThread(() -> {
                try {
                    activity.startActivity(new Intent(activity, RgpuiPathPicker.class));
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
            synchronized (RgpuiPathPicker.class) {
                if (pending == current) pending = null;
            }
        }
    }

    private boolean launched = false;

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        synchronized (RgpuiPathPicker.class) { request = pending; }
        if (request == null) { finish(); return; }
    }

    /**
     * 必须在 onResume 之后才拉起系统选择器：在 onCreate 里调 startActivityForResult
     * 时本 Activity 的窗口还没 resume，某些 OEM（实测三星 One UI / Android 9）会把它
     * 和上层 DocumentsUI 一起置成 "stopped but visible"，触摸不投递、结果也回不来。
     */
    @Override protected void onResume() {
        super.onResume();
        if (launched || request == null) return;
        launched = true;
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
            } else if (request.create) {
                intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType(request.mimeType == null || request.mimeType.isEmpty() ? "*/*" : request.mimeType);
                intent.putExtra(Intent.EXTRA_TITLE, request.suggestedName == null ? "export.bin" : request.suggestedName);
                intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                code = PICK_CREATE;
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
                // 非 primary/home/raw 等可映射 provider：回退返回 content:// URI。
                // 调用方拿到的是 URI 字符串，不能当作本地文件系统路径直接 read_dir。
                request.complete(new String[]{uri.toString()}, null);
            }
            finish();
            return;
        }

        if (code == PICK_CREATE) {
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
            request.complete(new String[]{uri.toString()}, null);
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
     *
     * 仅外置存储 provider（authority 为 com.android.externalstorage.documents）的
     * primary/home/raw docId 能可靠映射到真实文件路径。第三方 provider 的 docId
     * 是不透明的（可能形如 "/" 或 "root"），绝不能当成文件路径——否则会把文档树
     * 误映射到 "/" 等错误位置，导致后续 read_dir 读到系统根目录。这类 provider
     * 一律返回 null，由调用方回退 content:// URI，走通用 SAF 读写路径。
     */
    private String treeUriToPath(Uri uri) {
        if (!"com.android.externalstorage.documents".equals(uri.getAuthority())) {
            return null;
        }
        try {
            String docId = DocumentsContract.getTreeDocumentId(uri);
            if (docId == null) return null;
            String[] parts = docId.split(":", 2);
            String type = parts.length > 0 ? parts[0] : "";
            String rel = parts.length > 1 ? parts[1] : "";
            File target;
            if ("primary".equalsIgnoreCase(type)) {
                File base = Environment.getExternalStorageDirectory();
                target = rel.isEmpty() ? base : new File(base, rel);
            } else if ("home".equalsIgnoreCase(type)) {
                File docs = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOCUMENTS);
                target = rel.isEmpty() ? docs : new File(docs, rel);
            } else if ("raw".equalsIgnoreCase(type) && !rel.isEmpty()) {
                target = new File(rel);
            } else {
                return null;
            }
            // 只有在路径真实存在时才映射，避免把不存在的 docId 当成可写目录。
            return target.exists() ? target.getAbsolutePath() : null;
        } catch (Exception ignored) {
            return null;
        }
    }

    /**
     * 列出 content:// tree/document URI 的子项。返回 "name\tisDir\turi" 数组。
     *
     * 通用 SAF 导航必须能深入任意层级：根 tree URI（.../tree/<root>）与树内
     * document URI（.../tree/<root>/document/<child>）要分别处理。DocumentsContract
     * 的 getTreeDocumentId / buildDocumentUriUsingTree 内部要求路径倒数第二段是
     * "tree"，对 document URI 会抛 IllegalArgumentException；isTreeUri() 对两者
     * 都返回 true，不能用来区分。这里用 "倒数第二段是否为 tree" 精确判定。
     */
    public static String[] listChildren(Activity activity, String uriString) throws Exception {
        Uri uri = Uri.parse(uriString);
        java.util.List<String> segments = uri.getPathSegments();
        boolean treeRoot = segments.size() >= 2 && "tree".equals(segments.get(segments.size() - 2));

        Uri childrenUri;
        if (treeRoot) {
            // 根 tree URI：用 tree 系列 API，构建以该 tree 为根的子文档查询。
            String rootId = DocumentsContract.getTreeDocumentId(uri);
            childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(uri, rootId);
        } else if (DocumentsContract.isDocumentUri(activity, uri)) {
            // 树内 document URI（含 .../document/<child>）：用 document 系列 API。
            String docId = DocumentsContract.getDocumentId(uri);
            childrenUri = DocumentsContract.buildChildDocumentsUri(uri.getAuthority(), docId);
        } else {
            throw new IllegalArgumentException("不支持的 SAF URI: " + uriString);
        }

        ArrayList<String> out = new ArrayList<>();
        String[] projection = new String[]{
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_MIME_TYPE,
        };
        try (Cursor cursor = activity.getContentResolver().query(childrenUri, projection, null, null, null)) {
            if (cursor != null) {
                int idIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID);
                int nameIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME);
                int mimeIdx = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE);
                while (cursor.moveToNext()) {
                    String childId = idIdx >= 0 ? cursor.getString(idIdx) : null;
                    String name = nameIdx >= 0 ? cursor.getString(nameIdx) : null;
                    String mime = mimeIdx >= 0 ? cursor.getString(mimeIdx) : null;
                    if (childId == null) continue;
                    if (name == null || name.isEmpty()) name = childId;
                    boolean isDir = DocumentsContract.Document.MIME_TYPE_DIR.equals(mime);
                    // 子 URI 必须沿用与父 URI 相同的形态，否则下一层导航会再次踩到
                    // getTreeDocumentId 的倒数第二段约束。根 tree 用 usingTree，
                    // document 分支用普通 buildDocumentUri。
                    Uri childUri = treeRoot
                            ? DocumentsContract.buildDocumentUriUsingTree(uri, childId)
                            : DocumentsContract.buildDocumentUri(uri.getAuthority(), childId);
                    out.add(name + "\t" + isDir + "\t" + childUri.toString());
                }
            }
        }
        return out.toArray(new String[0]);
    }

    /** 读取 content:// URI 的全部字节。 */
    public static byte[] readUri(Activity activity, String uriString) throws Exception {
        Uri uri = Uri.parse(uriString);
        try (java.io.InputStream input = activity.getContentResolver().openInputStream(uri);
             java.io.ByteArrayOutputStream output = new java.io.ByteArrayOutputStream()) {
            if (input == null) throw new IOException("Could not open input stream for " + uriString);
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) output.write(buffer, 0, count);
            return output.toByteArray();
        }
    }

    /** 将字节写入 content:// URI。 */
    public static void writeUriBytes(Activity activity, String uriString, byte[] bytes) throws Exception {
        Uri uri = Uri.parse(uriString);
        try (java.io.OutputStream output = activity.getContentResolver().openOutputStream(uri, "wt")) {
            if (output == null) throw new IOException("Could not open output stream for " + uriString);
            output.write(bytes);
            output.flush();
        }
    }

    /** 将本地文件内容写入 SAF content:// URI（用于 ACTION_CREATE_DOCUMENT 提交）。 */
    public static void writeUri(Activity activity, String uriString, String localPath) throws Exception {
        Uri uri = Uri.parse(uriString);
        try (java.io.InputStream input = new java.io.FileInputStream(localPath);
             java.io.OutputStream output = activity.getContentResolver().openOutputStream(uri, "wt")) {
            if (output == null) throw new IOException("Could not open output stream for " + uriString);
            byte[] buffer = new byte[64 * 1024];
            int count;
            while ((count = input.read(buffer)) != -1) output.write(buffer, 0, count);
            output.flush();
        }
    }

    @Override protected void onDestroy() {
        // 用户按返回 / 最近任务划掉 / 系统回收等异常路径一律放行等待方，
        // 否则 Rust 侧的 CountDownLatch 会一直等到 300s 超时。
        if (request != null) request.complete(null, null);
        super.onDestroy();
    }
}
