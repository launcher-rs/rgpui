package launcher.rgpui;

import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;

/**
 * 输入法连接：提交方向透传给 Rust；查询方向读本地快照，绝不阻塞 UI 线程。
 *
 * <p>文本本体在 native 的 InputHandler 里。native 在每次 IME 操作后调用
 * {@link #updateSnapshot} 单向推送新状态；Java 侧只维护一份供 InputConnection
 * 查询的缓存，因此 getTextBeforeCursor 等可以同步返回（不会 ANR / 死锁）。
 */
public class RgpuiInputConnection extends BaseInputConnection {
    // 由 native 事件线程推送、UI 线程读取；用 volatile 保证可见性。
    private static volatile String sText = "";
    private static volatile int sSelectionStart = 0;
    private static volatile int sSelectionEnd = 0;
    private static volatile int sMarkedStart = -1;
    private static volatile int sMarkedEnd = -1;

    public RgpuiInputConnection(View targetView, boolean fullEditor) {
        super(targetView, fullEditor);
    }

    /** native 单向推送输入状态快照（不会等待返回值）。偏移为 UTF-16 单元。 */
    public static void updateSnapshot(String text, int selStart, int selEnd,
                                      int markedStart, int markedEnd) {
        sText = text == null ? "" : text;
        int len = sText.length();
        sSelectionStart = clamp(selStart, len);
        sSelectionEnd = clamp(Math.max(selStart, selEnd), len);
        sMarkedStart = markedStart < 0 ? -1 : clamp(markedStart, len);
        sMarkedEnd = markedEnd < 0 ? -1 : clamp(Math.max(markedStart, markedEnd), len);
    }

    private static int clamp(int value, int length) {
        return Math.max(0, Math.min(value, length));
    }

    @Override
    public boolean commitText(CharSequence text, int newCursorPosition) {
        nativeCommitText(text.toString());
        return true;
    }

    @Override
    public boolean setComposingText(CharSequence text, int newCursorPosition) {
        nativeSetComposingText(text.toString(), newCursorPosition);
        return true;
    }

    @Override
    public boolean finishComposingText() {
        nativeFinishComposing();
        return true;
    }

    @Override
    public boolean deleteSurroundingText(int beforeLength, int afterLength) {
        nativeDeleteSurroundingText(beforeLength, afterLength);
        return true;
    }

    @Override
    public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
        // core 按 UTF-16 单元处理删除；这里先把 code point 数换算成 UTF-16 数，
        // 否则删 emoji 等增补字符时会少删一半代理对。
        nativeDeleteSurroundingText(
                utf16Before(sSelectionStart, beforeLength),
                utf16After(sSelectionEnd, afterLength));
        return true;
    }

    /** 从 offset 向前数 count 个 code point，返回对应的 UTF-16 单元数。 */
    private static int utf16Before(int offset, int count) {
        final String text = sText;
        final int from = clamp(offset, text.length());
        int index = from;
        for (int i = 0; i < count && index > 0; i++) {
            index--;
            if (index > 0 && Character.isLowSurrogate(text.charAt(index))
                    && Character.isHighSurrogate(text.charAt(index - 1))) {
                index--;
            }
        }
        return from - index;
    }

    /** 从 offset 向后数 count 个 code point，返回对应的 UTF-16 单元数。 */
    private static int utf16After(int offset, int count) {
        final String text = sText;
        final int from = clamp(offset, text.length());
        int index = from;
        for (int i = 0; i < count && index < text.length(); i++) {
            if (index + 1 < text.length() && Character.isHighSurrogate(text.charAt(index))
                    && Character.isLowSurrogate(text.charAt(index + 1))) {
                index += 2;
            } else {
                index++;
            }
        }
        return index - from;
    }

    @Override
    public boolean sendKeyEvent(KeyEvent event) {
        nativeSendKeyEvent(event.getKeyCode(), event.getAction());
        return true;
    }

    @Override
    public boolean performEditorAction(int actionCode) {
        nativePerformEditorAction(actionCode);
        return true;
    }

    @Override
    public boolean setSelection(int start, int end) {
        // 输入法移动光标：先更新本地缓存；native 侧下个快照会校正。
        int len = sText.length();
        sSelectionStart = clamp(start, len);
        sSelectionEnd = clamp(Math.max(start, end), len);
        // 同步给 core，否则下一次快照会把 native 侧旧光标写回来。
        nativeSetSelection(sSelectionStart, sSelectionEnd);
        return true;
    }

    @Override
    public CharSequence getTextBeforeCursor(int length, int flags) {
        int end = sSelectionStart;
        int begin = Math.max(0, end - Math.max(0, length));
        return begin < end ? sText.subSequence(begin, end) : "";
    }

    @Override
    public CharSequence getTextAfterCursor(int length, int flags) {
        int begin = sSelectionEnd;
        int end = Math.min(sText.length(), begin + Math.max(0, length));
        return begin < end ? sText.subSequence(begin, end) : "";
    }

    @Override
    public CharSequence getSelectedText(int flags) {
        if (sSelectionStart == sSelectionEnd) return null;
        return sText.subSequence(sSelectionStart, sSelectionEnd);
    }

    @Override
    public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
        ExtractedText extracted = new ExtractedText();
        extracted.text = sText;
        extracted.selectionStart = sSelectionStart;
        extracted.selectionEnd = sSelectionEnd;
        extracted.startOffset = 0;
        if (sMarkedStart >= 0 && sMarkedEnd >= sMarkedStart) {
            extracted.partialStartOffset = sMarkedStart;
            extracted.partialEndOffset = sMarkedEnd;
        } else {
            extracted.partialStartOffset = -1;
            extracted.partialEndOffset = -1;
        }
        return extracted;
    }

    @Override
    public boolean beginBatchEdit() {
        return true;
    }

    @Override
    public boolean endBatchEdit() {
        return true;
    }

    @Override
    public boolean reportFullscreenMode(boolean enabled) {
        return false;
    }

    @Override
    public boolean clearMetaKeyStates(int states) {
        return false;
    }

    private static native void nativeCommitText(String text);

    private static native void nativeSetComposingText(String text, int newCursor);

    private static native void nativeFinishComposing();

    private static native void nativeDeleteSurroundingText(int beforeLength, int afterLength);

    private static native void nativeSetSelection(int start, int end);

    private static native void nativeSendKeyEvent(int keyCode, int action);

    private static native void nativePerformEditorAction(int actionCode);
}
