package dev.vett.mobile;

import android.content.Context;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;

/**
 * An invisible view the on-screen keyboard types into. egui owns the text, so it only passes
 * on what changes: how many characters go, and which come.
 */
final class TypedView extends View {
    TypedView(Context context) {
        super(context);
        setFocusable(true);
        setFocusableInTouchMode(true);
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo out) {
        // No suggestions: a keyboard that rewrites words would need the text around them.
        out.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD;
        out.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_ACTION_NONE;
        return new Connection(this);
    }

    private static final class Connection extends BaseInputConnection {
        /** What the keyboard is still composing, which egui has already. */
        private String composing = "";

        Connection(View view) {
            super(view, false);
        }

        private void replace(CharSequence next) {
            String text = next == null ? "" : next.toString();
            int same = 0;
            int most = Math.min(composing.length(), text.length());
            while (same < most && composing.charAt(same) == text.charAt(same)) {
                same++;
            }
            // Not between the halves of an emoji.
            if (same > 0 && Character.isHighSurrogate(composing.charAt(same - 1))) {
                same--;
            }
            int back = composing.codePointCount(same, composing.length());
            VettActivity.nativeText(back, text.substring(same));
        }

        @Override
        public boolean setComposingText(CharSequence text, int cursor) {
            replace(text);
            composing = text == null ? "" : text.toString();
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int cursor) {
            replace(text);
            composing = "";
            return true;
        }

        @Override
        public boolean finishComposingText() {
            composing = "";
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            if (before > 0) {
                VettActivity.nativeText(before, "");
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int before, int after) {
            return deleteSurroundingText(before, after);
        }

        @Override
        public boolean performEditorAction(int action) {
            VettActivity.nativeEnter();
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            switch (event.getKeyCode()) {
                case KeyEvent.KEYCODE_DEL:
                    VettActivity.nativeText(1, "");
                    return true;
                case KeyEvent.KEYCODE_ENTER:
                case KeyEvent.KEYCODE_NUMPAD_ENTER:
                    VettActivity.nativeEnter();
                    return true;
                default:
                    int ch = event.getUnicodeChar();
                    if (ch != 0) {
                        VettActivity.nativeText(0, new String(Character.toChars(ch)));
                    }
                    return true;
            }
        }
    }
}
