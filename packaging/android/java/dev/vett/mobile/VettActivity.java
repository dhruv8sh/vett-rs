package dev.vett.mobile;

import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Insets;
import android.graphics.Rect;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.inputmethod.InputMethodManager;

/**
 * The egui app (libvett_mobile_app.so) plus what a NativeActivity cannot do by itself: text
 * from the on-screen keyboard ({@link TypedView}), the clipboard, opening links, the room the
 * system's bars and the keyboard take, and handing over a pairing link.
 *
 * <p>The native code calls the public methods, from its own thread.
 */
public class VettActivity extends NativeActivity {
    static {
        // For the native methods; NativeActivity loads the same library for drawing.
        System.loadLibrary("vett_mobile_app");
    }

    static native void nativeText(int back, String text);

    static native void nativeEnter();

    private static native void nativeLink(String text);

    private static native void nativeInsets(int left, int top, int right, int bottom);

    private static native void nativeResumed();

    private TypedView typed;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        typed = new TypedView(this);
        addContentView(typed, new ViewGroup.LayoutParams(1, 1));
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            decor.setOnApplyWindowInsetsListener(VettActivity::insets);
        } else {
            decor.getViewTreeObserver().addOnGlobalLayoutListener(() -> visibleFrame(decor));
        }
        // Not again when the system restores the activity: its code is spent.
        if (state == null) {
            handle(getIntent());
        }
    }

    private static WindowInsets insets(View view, WindowInsets all) {
        if (Build.VERSION.SDK_INT >= 30) {
            Insets i = all.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
            nativeInsets(i.left, i.top, i.right, i.bottom);
        }
        return view.onApplyWindowInsets(all);
    }

    private static void visibleFrame(View decor) {
        Rect free = new Rect();
        decor.getWindowVisibleDisplayFrame(free);
        nativeInsets(free.left, free.top, Math.max(0, decor.getWidth() - free.right),
                Math.max(0, decor.getHeight() - free.bottom));
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handle(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        nativeResumed();
    }

    private static void handle(Intent intent) {
        Uri link = intent == null ? null : intent.getData();
        if (link != null && "vett".equals(link.getScheme())) {
            nativeLink(link.toString());
        }
    }

    /** Shows or hides the on-screen keyboard. */
    public void keyboard(boolean show) {
        runOnUiThread(() -> {
            InputMethodManager keys =
                    (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
            if (show) {
                typed.requestFocus();
                keys.showSoftInput(typed, 0);
            } else {
                keys.hideSoftInputFromWindow(typed.getWindowToken(), 0);
            }
        });
    }

    public void copy(String text) {
        runOnUiThread(() -> clipboard().setPrimaryClip(ClipData.newPlainText("vett", text)));
    }

    /** Answers with {@link #nativeLink}, for the pairing screen. */
    public void paste() {
        runOnUiThread(() -> {
            ClipData clip = clipboard().getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
                CharSequence text = clip.getItemAt(0).coerceToText(this);
                nativeLink(text == null ? "" : text.toString());
            } else {
                nativeLink("");
            }
        });
    }

    private ClipboardManager clipboard() {
        return (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
    }

    /** Opens a web page in the browser. */
    public void open(String url) {
        runOnUiThread(() -> {
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
            } catch (android.content.ActivityNotFoundException e) {
                android.widget.Toast.makeText(this, "No app opens " + url,
                        android.widget.Toast.LENGTH_LONG).show();
            }
        });
    }

    /** Leaves the app as the home button does. */
    public void leave() {
        runOnUiThread(() -> moveTaskToBack(true));
    }
}
