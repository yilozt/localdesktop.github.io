package io.github.localdesktop;

import android.app.Activity;
import android.content.Context;
import android.os.Build;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.util.DisplayMetrics;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsAnimation;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CursorAnchorInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.ExtractedText;
import android.view.inputmethod.ExtractedTextRequest;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.nio.charset.StandardCharsets;
import java.util.List;

/**
 * The Android keyboard on the phone's own screen, typing into the desktop shown there.
 */
final class PhoneKeyboard {
    private static View input;
    /** What last took the text of the Android keyboard: `input`, or a button of the trackpad. */
    private static View typing;
    /** What the text field on the desktop is for: see {@link android.text.InputType}. */
    private static int inputType = InputType.TYPE_CLASS_TEXT;
    /** The connection the Android keyboard types through now. */
    private static Writer active;
    /** Where the desktop's text cursor is on the phone, in thousandths of the desktop. */
    private static float cursorX = 0.5f;
    private static float cursorY = 0.35f;

    private PhoneKeyboard() {}

    static void show(Activity activity) {
        final View input = attach(activity);
        input.setFocusableInTouchMode(true);
        input.requestFocus();
        // After the input method has connected to the newly focused view.
        input.post(new Runnable() {
            @Override
            public void run() {
                // It may still have the empty connection of `leave`.
                manager(input).restartInput(input);
                manager(input).showSoftInput(input, 0);
            }
        });
    }

    static void hide() {
        if (input == null) {
            return;
        }
        clearComposition();
        manager(input).hideSoftInputFromWindow(input.getWindowToken(), 0);
        leave();
    }

    /** The Android keyboard put away a word it was still composing. */
    static void clearComposition() {
        if (active != null) {
            active.clearPreedit();
        }
    }

    private static void leave() {
        clearComposition();
        input.setFocusable(false);
        input.clearFocus();
        // Nothing else takes the text now, so Android would leave the keyboard connected, and it
        // comes back by itself with the next key.
        manager(input).restartInput(input);
    }

    /** Where the desktop's text cursor is, in thousandths of the screen. */
    static void setCursor(int x, int y) {
        cursorX = Math.max(0, Math.min(1000, x)) / 1000f;
        cursorY = Math.max(0, Math.min(1000, y)) / 1000f;
        if (active != null) {
            active.cursorChanged();
        }
    }

    /** Another text field takes what is typed from now on. */
    static void setInputType(int inputType) {
        PhoneKeyboard.inputType = inputType;
        if (typing != null) {
            manager(typing).restartInput(typing);
        }
    }

    private static InputMethodManager manager(View view) {
        return (InputMethodManager)
                view.getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
    }

    private static View attach(Activity activity) {
        if (input != null && input.getContext() == activity) {
            return input;
        }
        input = new View(activity) {
            @Override
            public boolean onCheckIsTextEditor() {
                return true;
            }

            @Override
            public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
                return isFocusable() ? connect(this, outAttrs) : null;
            }
        };
        activity.addContentView(input, new ViewGroup.LayoutParams(1, 1));
        // NativeActivity leaves the keyboard state unspecified, so with a text view focused Android
        // brings the keyboard back by itself whenever the app comes to the front.
        activity.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN
                | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        if (Build.VERSION.SDK_INT >= 30) {
            Follower follower = new Follower();
            input.setOnApplyWindowInsetsListener(follower);
            // Android doesn't tell the views in it about animations.
            activity.getWindow().getDecorView().setWindowInsetsAnimationCallback(follower);
        }
        return input;
    }

    /** Tells where the keyboard is. A class of its own, because Android 10 can't load it. */
    private static final class Follower extends WindowInsetsAnimation.Callback
            implements View.OnApplyWindowInsetsListener {
        private boolean isUp;
        private boolean slides;
        /** How much of the screen's bottom it covers, in pixels, and will once it came to rest. */
        private int covered;
        private int end;

        Follower() {
            super(DISPATCH_MODE_CONTINUE_ON_SUBTREE);
        }

        /** Before the keyboard slides, this comes with where it will be. */
        @Override
        public WindowInsets onApplyWindowInsets(View view, WindowInsets insets) {
            boolean visible = insets.isVisible(WindowInsets.Type.ime());
            end = insets.getInsets(WindowInsets.Type.ime()).bottom;
            // A floating keyboard covers nothing, but brings the navigation bar.
            if (end <= insets.getInsetsIgnoringVisibility(WindowInsets.Type.navigationBars()).bottom) {
                end = 0;
            }
            if (!slides) {
                covered = end;
            }
            nativeOnInset(covered, end);
            if (!visible && isUp) {
                // Put away with the back gesture.
                leave();
            }
            isUp = visible;
            return insets;
        }

        @Override
        public void onPrepare(WindowInsetsAnimation animation) {
            slides |= isKeyboard(animation);
        }

        @Override
        public WindowInsets onProgress(WindowInsets insets, List<WindowInsetsAnimation> all) {
            if (slides && covered + end > 0) {
                covered = insets.getInsets(WindowInsets.Type.ime()).bottom;
                nativeOnInset(covered, end);
            }
            return insets;
        }

        @Override
        public void onEnd(WindowInsetsAnimation animation) {
            if (isKeyboard(animation)) {
                slides = false;
                // It may have been stopped on its way.
                input.requestApplyInsets();
            }
        }

        private static boolean isKeyboard(WindowInsetsAnimation animation) {
            return (animation.getTypeMask() & WindowInsets.Type.ime()) != 0;
        }
    }

    /** What the Android keyboard types into the desktop with, while `view` has the focus. */
    static InputConnection connect(View view, EditorInfo outAttrs) {
        if (active != null) {
            active.clearPreedit();
        }
        typing = view;
        outAttrs.inputType = inputType;
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN
                | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_ACTION_NONE;
        outAttrs.initialSelStart = 0;
        outAttrs.initialSelEnd = 0;
        active = new Writer(view);
        return active;
    }

    /**
     * Keyboards go back to change words they already wrote. This keeps what they wrote, and passes
     * on how it changed.
     */
    private static final class Writer extends BaseInputConnection {
        private final View view;
        private int batches;
        /** What the desktop has of the committed text, since this connection started. */
        private String committed = "";
        /** Where the desktop's cursor is in `committed`. */
        private int cursor;
        /** What the desktop shows as preedit, and the cursor in it. */
        private String preedit = "";
        private int preeditBegin = -1;
        private int preeditEnd = -1;
        /** The input method asked to watch the editor text; its token is not 0. */
        private ExtractedTextRequest extractRequest;
        private final CursorAnchorInfo.Builder anchor = new CursorAnchorInfo.Builder();

        Writer(View view) {
            super(view, true);
            this.view = view;
        }

        @Override
        public boolean beginBatchEdit() {
            batches++;
            return true;
        }

        /** After every change: the superclass makes each of them a batch. */
        @Override
        public boolean endBatchEdit() {
            if (batches > 0 && --batches == 0) {
                passOn();
            }
            return batches > 0;
        }

        @Override
        public boolean finishComposingText() {
            boolean result = super.finishComposingText();
            if (batches == 0) {
                passOn();
            }
            return result;
        }

        @Override
        public boolean setSelection(int start, int end) {
            boolean result = super.setSelection(start, end);
            if (batches == 0) {
                passOn();
            }
            return result;
        }

        @Override
        public boolean requestCursorUpdates(int cursorUpdateMode) {
            // Some IMEs ask for updates without IMMEDIATE and wait for the first report before
            // showing their candidate window, so always send the current anchor right away.
            reportCursorAnchor();
            return true;
        }

        @Override
        public boolean requestCursorUpdates(int cursorUpdateMode, int cursorUpdateFilter) {
            return requestCursorUpdates(cursorUpdateMode);
        }

        /**
         * Hand the input method the editor's text and selection. BaseInputConnection always
         * returns null here; IMEs that mirror the editor through ExtractedText then have no
         * document to work with and may not show their candidate UI.
         */
        @Override
        public ExtractedText getExtractedText(ExtractedTextRequest request, int flags) {
            if (request != null
                    && (flags & InputConnection.GET_EXTRACTED_TEXT_MONITOR) != 0) {
                extractRequest = request;
            }
            return currentExtractedText(request);
        }

        private ExtractedText currentExtractedText(ExtractedTextRequest request) {
            Editable content = getEditable();
            ExtractedText extracted = new ExtractedText();
            extracted.text = request != null
                            && (request.flags & InputConnection.GET_TEXT_WITH_STYLES) != 0
                    ? content
                    : content.toString();
            extracted.startOffset = 0;
            extracted.partialStartOffset = -1;
            extracted.partialEndOffset = -1;
            extracted.selectionStart = Math.max(0, Selection.getSelectionStart(content));
            extracted.selectionEnd = Math.max(0, Selection.getSelectionEnd(content));
            extracted.flags = 0;
            return extracted;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            Editable content = getEditable();
            int length = content.length();
            int selStart = Math.min(Selection.getSelectionStart(content), Selection.getSelectionEnd(content));
            int selEnd = Math.max(Selection.getSelectionStart(content), Selection.getSelectionEnd(content));
            selStart = Math.max(0, Math.min(selStart, length));
            selEnd = Math.max(selStart, Math.min(selEnd, length));
            int availableBefore = selStart;
            int availableAfter = length - selEnd;
            boolean result = super.deleteSurroundingText(before, after);
            // The shadow text is changed before keys for what it didn't have go out.
            passOn();
            for (int i = availableBefore; i < before; i++) {
                press(KeyEvent.KEYCODE_DEL);
            }
            for (int i = availableAfter; i < after; i++) {
                press(KeyEvent.KEYCODE_FORWARD_DEL);
            }
            return result;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            boolean pressed = event.getAction() == KeyEvent.ACTION_DOWN;
            if (event.getKeyCode() == KeyEvent.KEYCODE_DEL && cursor > 0 && preedit.isEmpty()) {
                if (pressed) {
                    deleteSurroundingText(
                            Character.charCount(committed.codePointBefore(cursor)), 0);
                }
                return true;
            }
            if (pressed && !preedit.isEmpty()) {
                // A key such as an arrow goes to the committed text.
                super.finishComposingText();
                passOn();
            }
            boolean hadText = !committed.isEmpty() || !preedit.isEmpty();
            if (!TrackpadControls.forwardKey(event)) {
                return super.sendKeyEvent(event);
            }
            if (!pressed && hadText) {
                // The cursor may be anywhere now.
                manager(view).restartInput(view);
            }
            return true;
        }

        @Override
        public boolean performContextMenuAction(int id) {
            if (id == android.R.id.selectAll) {
                pressWithControl(KeyEvent.KEYCODE_A);
            } else if (id == android.R.id.cut) {
                pressWithControl(KeyEvent.KEYCODE_X);
            } else if (id == android.R.id.copy) {
                pressWithControl(KeyEvent.KEYCODE_C);
            } else if (id == android.R.id.paste) {
                pressWithControl(KeyEvent.KEYCODE_V);
            } else {
                return false;
            }
            return true;
        }

        private void passOn() {
            Editable content = getEditable();
            String now = content.toString();
            int length = now.length();
            int compStart = getComposingSpanStart(content);
            int compEnd = getComposingSpanEnd(content);
            if (compStart < 0 || compEnd < 0) {
                compStart = compEnd = -1;
            } else {
                if (compStart > compEnd) {
                    int swap = compStart;
                    compStart = compEnd;
                    compEnd = swap;
                }
                compStart = Math.max(0, Math.min(compStart, length));
                compEnd = Math.max(compStart, Math.min(compEnd, length));
                if (compStart == compEnd) {
                    compStart = compEnd = -1;
                }
            }
            int selStart = Math.max(0, Math.min(Selection.getSelectionStart(content), length));
            int selEnd = Math.max(0, Math.min(Selection.getSelectionEnd(content), length));
            if (selStart > selEnd) {
                int swap = selStart;
                selStart = selEnd;
                selEnd = swap;
            }
            String nextPreedit;
            String nextCommitted;
            int begin = -1;
            int stop = -1;
            int nextEnd;
            if (compStart >= 0) {
                nextPreedit = now.substring(compStart, compEnd);
                nextCommitted = now.substring(0, compStart) + now.substring(compEnd);
                int start = Math.max(compStart, Math.min(selStart, compEnd)) - compStart;
                int end = Math.max(compStart, Math.min(selEnd, compEnd)) - compStart;
                begin = utf8Length(nextPreedit, start);
                stop = utf8Length(nextPreedit, end);
                nextEnd = mapCommitted(selEnd, compStart, compEnd);
            } else {
                nextPreedit = "";
                nextCommitted = now;
                nextEnd = selEnd;
            }
            if (nextPreedit.isEmpty()) {
                begin = stop = -1;
            }

            boolean changed = !nextCommitted.equals(committed);
            String removed = "";
            String inserted = "";
            if (changed) {
                int same = 0;
                int most = Math.min(cursor, nextEnd);
                while (same < most
                        && same < committed.length()
                        && same < nextCommitted.length()
                        && committed.charAt(same) == nextCommitted.charAt(same)) {
                    same++;
                }
                if (same > 0 && Character.isHighSurrogate(committed.charAt(same - 1))) {
                    same--;
                }
                int rest = 0;
                int maxRest = Math.min(committed.length(), nextCommitted.length()) - same;
                while (rest < maxRest
                        && committed.charAt(committed.length() - 1 - rest)
                                == nextCommitted.charAt(nextCommitted.length() - 1 - rest)) {
                    rest++;
                }
                if (rest > 0
                        && (Character.isLowSurrogate(
                                    committed.charAt(committed.length() - rest))
                                || Character.isLowSurrogate(
                                    nextCommitted.charAt(nextCommitted.length() - rest)))) {
                    rest--;
                }
                int moveTo = committed.length() - rest;
                if (!preedit.isEmpty() && moveTo != cursor) {
                    // Arrow keys on the committed text, not inside the preedit.
                    sendEdit("", "", "", -1, -1);
                }
                moveCursor(moveTo);
                removed = committed.substring(same, cursor);
                inserted = nextCommitted.substring(same, nextCommitted.length() - rest);
                committed = nextCommitted;
                cursor = nextCommitted.length() - rest;
            }

            if (changed) {
                if (nextEnd != cursor && !nextPreedit.isEmpty()) {
                    sendEdit(removed, inserted, "", -1, -1);
                    moveCursor(nextEnd);
                    sendEdit("", "", nextPreedit, begin, stop);
                } else if (nextEnd != cursor) {
                    sendEdit(removed, inserted, "", -1, -1);
                    moveCursor(nextEnd);
                } else if (!removed.isEmpty()
                        || !inserted.isEmpty()
                        || !nextPreedit.equals(preedit)
                        || (!nextPreedit.isEmpty()
                                && (begin != preeditBegin || stop != preeditEnd))) {
                    sendEdit(removed, inserted, nextPreedit, begin, stop);
                }
            } else if (nextEnd != cursor) {
                if (!preedit.isEmpty()) {
                    sendEdit("", "", "", -1, -1);
                }
                moveCursor(nextEnd);
                if (!nextPreedit.isEmpty()) {
                    sendEdit("", "", nextPreedit, begin, stop);
                }
            } else if (!nextPreedit.equals(preedit)
                    || (!nextPreedit.isEmpty()
                            && (begin != preeditBegin || stop != preeditEnd))) {
                sendEdit("", "", nextPreedit, begin, stop);
            }
            manager(view).updateSelection(view, Selection.getSelectionStart(content),
                    Selection.getSelectionEnd(content),
                    getComposingSpanStart(content), getComposingSpanEnd(content));
            if (extractRequest != null) {
                manager(view).updateExtractedText(
                        view, extractRequest.token, currentExtractedText(extractRequest));
            }
            reportCursorAnchor();
        }

        /** Forget what the app shows as preedit, if anything. */
        void clearPreedit() {
            if (!preedit.isEmpty()) {
                sendEdit("", "", "", -1, -1);
            }
        }

        private void sendEdit(
                String removed, String inserted, String nextPreedit, int begin, int stop) {
            nativeOnEdit(removed, inserted, nextPreedit, begin, stop);
            preedit = nextPreedit;
            preeditBegin = begin;
            preeditEnd = stop;
            reportCursorAnchor();
        }

        /** The desktop text cursor moved. */
        void cursorChanged() {
            reportCursorAnchor();
        }

        /** Tell the input method where its candidate window should go. */
        private void reportCursorAnchor() {
            Editable content = getEditable();
            int selStart = Selection.getSelectionStart(content);
            int selEnd = Selection.getSelectionEnd(content);
            if (selStart < 0) selStart = 0;
            if (selEnd < 0) selEnd = selStart;
            if (selEnd < selStart) {
                int swap = selStart;
                selStart = selEnd;
                selEnd = swap;
            }
            int compStart = getComposingSpanStart(content);
            int compEnd = getComposingSpanEnd(content);
            if (compStart > compEnd) {
                int swap = compStart;
                compStart = compEnd;
                compEnd = swap;
            }
            DisplayMetrics metrics = view.getResources().getDisplayMetrics();
            float x = metrics.widthPixels * 0.5f;
            float y = metrics.heightPixels * 0.35f;
            View root = view.getRootView();
            int width = root.getWidth();
            int height = root.getHeight();
            if (width > metrics.widthPixels / 2 && height > metrics.heightPixels / 2) {
                int[] at = new int[2];
                root.getLocationOnScreen(at);
                x = at[0] + width * cursorX;
                y = at[1] + height * cursorY;
            }
            float line = Math.max(metrics.density * 24f, 1f);
            anchor.reset();
            anchor.setMatrix(null);
            anchor.setSelectionRange(selStart, selEnd);
            if (compStart >= 0 && compEnd > compStart) {
                anchor.setComposingText(compStart, content.subSequence(compStart, compEnd));
            }
            anchor.setInsertionMarkerLocation(x, y, y + line * 0.75f, y + line,
                    CursorAnchorInfo.FLAG_HAS_VISIBLE_REGION);
            manager(view).updateCursorAnchorInfo(view, anchor.build());
        }

        private void moveCursor(int to) {
            to = Math.max(0, Math.min(to, committed.length()));
            if (to > 0 && to < committed.length() && Character.isLowSurrogate(committed.charAt(to))) {
                to--;
            }
            for (; cursor < to; cursor = committed.offsetByCodePoints(cursor, 1)) {
                press(KeyEvent.KEYCODE_DPAD_RIGHT);
            }
            for (; cursor > to; cursor = committed.offsetByCodePoints(cursor, -1)) {
                press(KeyEvent.KEYCODE_DPAD_LEFT);
            }
        }

        private static int mapCommitted(int index, int compStart, int compEnd) {
            if (index <= compStart) {
                return index;
            }
            if (index <= compEnd) {
                return compStart;
            }
            return index - (compEnd - compStart);
        }

        private static int utf8Length(String text, int chars) {
            int end = Math.max(0, Math.min(chars, text.length()));
            if (end > 0 && end < text.length() && Character.isLowSurrogate(text.charAt(end))) {
                end--;
            }
            return text.substring(0, end).getBytes(StandardCharsets.UTF_8).length;
        }

        private static void press(int keyCode) {
            TrackpadControls.forwardKey(new KeyEvent(KeyEvent.ACTION_DOWN, keyCode));
            TrackpadControls.forwardKey(new KeyEvent(KeyEvent.ACTION_UP, keyCode));
        }

        private static void pressWithControl(int keyCode) {
            TrackpadControls.forwardKey(new KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_CTRL_LEFT));
            press(keyCode);
            TrackpadControls.forwardKey(new KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_CTRL_LEFT));
        }
    }

    /**
     * The Android input method removed `removed` before the cursor, wrote `text`, and shows
     * `preedit` underlined with its cursor from `cursorBegin` to `cursorEnd` bytes in it (-1 when
     * hidden).
     */
    private static native void nativeOnEdit(
            String removed, String text, String preedit, int cursorBegin, int cursorEnd);

    /** See {@link Follower}. */
    static native void nativeOnInset(int covered, int end);
}
