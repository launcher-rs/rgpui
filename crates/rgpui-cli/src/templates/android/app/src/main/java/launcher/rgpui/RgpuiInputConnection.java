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

    /**
     * 光标位于块首（偏移 0）时的退格哨兵。
     *
     * <p>原生 {@code deleteSurroundingText} 在选区为 0..0 时算出的删除范围为空，
     * Rust 侧输入处理器收不到任何回调，块首降级/合并、空块删除等块级退格语义
     * 会被吞掉。这里改发 ASCII 退格控制字符，由 Rust 侧
     * {@code Block::replace_text_in_range} 转交块级退格处理。
     */
    private static final String BLOCK_START_BACKSPACE = "\u0008";

    /**
     * 光标在块首且不在组合态时，把退格转发成哨兵字符；返回是否已接管。
     */
    private static boolean forwardBlockStartBackspace() {
        // 未组合态时 native 快照推来的 marked 可能是 0..0（而非 -1），
        // 因此以「marked 区间为空」判断不在组合态，避免块首退格永远不触发。
        boolean notComposing = sMarkedStart < 0 || sMarkedEnd <= sMarkedStart;
        if (sSelectionStart == 0 && sSelectionEnd == 0 && notComposing) {
            nativeCommitText(BLOCK_START_BACKSPACE);
            return true;
        }
        return false;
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
        // 块首退格：原生路径删除范围为空，改发哨兵交给块级退格处理。
        if (beforeLength > 0 && afterLength == 0 && forwardBlockStartBackspace()) {
            return true;
        }
        nativeDeleteSurroundingText(beforeLength, afterLength);
        return true;
    }

    @Override
    public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
        // core 按 UTF-16 单元处理删除；这里先把 code point 数换算成 UTF-16 数，
        // 否则删 emoji 等增补字符时会少删一半代理对。
        int before = utf16Before(sSelectionStart, beforeLength);
        int after = utf16After(sSelectionEnd, afterLength);
        if (before > 0 && after == 0 && forwardBlockStartBackspace()) {
            return true;
        }
        nativeDeleteSurroundingText(before, after);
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
        // 部分输入法把退格/回车走 sendKeyEvent：块首退格同样转成哨兵，
        // 否则 native 侧会按删除范围为空静默丢弃。
        if (event.getKeyCode() == KeyEvent.KEYCODE_DEL
                && event.getAction() == KeyEvent.ACTION_DOWN
                && forwardBlockStartBackspace()) {
            return true;
        }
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
