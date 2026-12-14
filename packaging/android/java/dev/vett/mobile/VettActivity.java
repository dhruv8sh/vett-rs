package dev.vett.mobile;

import android.Manifest;
import android.app.NativeActivity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.FileObserver;
import java.io.File;
import java.io.FileOutputStream;

/**
 * The egui app (libvett_mobile_app.so, as before) plus two things NativeActivity cannot do:
 * start the background notification service, and hand a tapped notification's subject to
 * the app (the file {@code open}, which the app reads).
 */
public class VettActivity extends NativeActivity {
    /** Starts the service once the app pairs, or once background notifications are turned on. */
    private FileObserver watcher;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= 33
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        }
        handle(getIntent());
        VettService.startIfWanted(this);
        watcher = new Watcher(this);
        watcher.startWatching();
    }

    /** A named class: d8 cannot convert this anonymous subclass. */
    private static final class Watcher extends FileObserver {
        private final VettActivity activity;

        Watcher(VettActivity activity) {
            super(activity.getFilesDir().getAbsolutePath(),
                    FileObserver.MOVED_TO | FileObserver.CLOSE_WRITE | FileObserver.DELETE);
            this.activity = activity;
        }

        @Override
        public void onEvent(int event, String path) {
            if ("paired.json".equals(path) || "background-off".equals(path)) {
                VettService.startIfWanted(activity);
            }
        }
    }

    @Override
    protected void onDestroy() {
        if (watcher != null) {
            watcher.stopWatching();
        }
        super.onDestroy();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handle(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        VettService.startIfWanted(this);
    }

    private void handle(Intent intent) {
        String open = intent == null ? null : intent.getStringExtra(VettService.EXTRA_OPEN);
        if (open == null || open.isEmpty()) {
            return;
        }
        try (FileOutputStream out = new FileOutputStream(new File(getFilesDir(), "open"))) {
            out.write(open.getBytes("UTF-8"));
        } catch (Exception e) {
            // The app opens on its dashboard instead.
        }
    }
}
