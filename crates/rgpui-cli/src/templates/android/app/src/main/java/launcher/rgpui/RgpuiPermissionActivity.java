package launcher.rgpui;

import android.app.Activity;
import android.os.Bundle;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicIntegerArray;

/**
 * 透明辅助 Activity：代 NativeActivity 接收 onRequestPermissionsResult。
 * 进程在权限对话框显示期间被杀时，重建后安静退出，不崩。
 */
public class RgpuiPermissionActivity extends Activity {
    private static final int REQUEST_CODE = 9002;
    private static final String KEY_WAITING = "rgpui_waiting_for_permission";

    static CountDownLatch sLatch;
    static String[] sPermissions;
    static AtomicIntegerArray sResults;
    static volatile boolean sShouldShowRationale;

    private boolean waitingForResult = false;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state != null && state.getBoolean(KEY_WAITING, false)) {
            waitingForResult = true;
            return;
        }
        if (sPermissions != null && sPermissions.length > 0) {
            waitingForResult = true;
            // 在 UI 线程问一次，用户按返回键时也能给出正确状态。
            sShouldShowRationale = shouldShowRequestPermissionRationale(sPermissions[0]);
            requestPermissions(sPermissions, REQUEST_CODE);
        } else {
            deliverResult();
            finish();
        }
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putBoolean(KEY_WAITING, waitingForResult);
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(code, permissions, grantResults);
        waitingForResult = false;
        if (code == REQUEST_CODE && sResults != null) {
            for (int i = 0; i < grantResults.length && i < sResults.length(); i++) {
                sResults.set(i, grantResults[i]);
            }
        }
        deliverResult();
        finish();
    }

    @Override
    public void onBackPressed() {
        waitingForResult = false;
        deliverResult();
        super.onBackPressed();
    }

    @Override
    protected void onDestroy() {
        // 用户从最近任务划掉等异常路径也要放等待方走。
        deliverResult();
        super.onDestroy();
    }

    static void deliverResult() {
        CountDownLatch latch = sLatch;
        if (latch != null) latch.countDown();
    }
}
