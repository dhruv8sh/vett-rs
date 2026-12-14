package dev.vett.mobile;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import java.io.File;

/**
 * Keeps the paired computer's event stream open while the app is closed and shows vett's
 * notifications. The work is native (android_service.rs): this class only starts it and
 * turns what it reports into Android notifications.
 */
public class VettService extends Service {
    static final String EXTRA_OPEN = "dev.vett.mobile.OPEN";
    private static final String ACTION_DISCONNECT = "dev.vett.mobile.DISCONNECT";
    private static final String STATUS = "status";
    private static final String EVENTS = "events";
    private static final int STATUS_ID = 1;
    private static final char US = '\u001f';

    private static volatile boolean running;
    private int nextId = 100;

    static {
        System.loadLibrary("vett_mobile_app");
    }

    private static native void nativeStart(String dir);

    private static native String nativeNext();

    /** Starts the service unless the user turned it off or the phone is not paired. */
    static void startIfWanted(Context context) {
        File dir = context.getFilesDir();
        if (running || new File(dir, "background-off").exists()
                || !new File(dir, "paired.json").exists()) {
            return;
        }
        Intent intent = new Intent(context, VettService.class);
        if (Build.VERSION.SDK_INT >= 26) {
            context.startForegroundService(intent);
        } else {
            context.startService(intent);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        NotificationChannel status =
                new NotificationChannel(STATUS, "Connection", NotificationManager.IMPORTANCE_MIN);
        status.setDescription("Shown while vett listens for updates from your computer");
        nm.createNotificationChannel(status);
        nm.createNotificationChannel(new NotificationChannel(
                EVENTS, "Reviews, builds and agents", NotificationManager.IMPORTANCE_DEFAULT));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_DISCONNECT.equals(intent.getAction())) {
            try {
                new File(getFilesDir(), "background-off").createNewFile();
            } catch (Exception e) {
                // Stopped for now all the same.
            }
            stopSelf();
            return START_NOT_STICKY;
        }
        Notification n = statusNotification("Connecting to your computer…");
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(STATUS_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(STATUS_ID, n);
        }
        if (!running) {
            running = true;
            nativeStart(getFilesDir().getAbsolutePath());
            Thread pump = new Thread(this::pump, "vett-notify");
            pump.setDaemon(true);
            pump.start();
        }
        return START_STICKY;
    }

    private void pump() {
        NotificationManager nm = getSystemService(NotificationManager.class);
        try {
            while (true) {
                String m = nativeNext();
                if (m == null || m.equals("X")) {
                    break;
                }
                if (m.isEmpty()) {
                    continue;
                }
                String[] f = m.split(String.valueOf(US), -1);
                if (f[0].equals("S") && f.length >= 2) {
                    nm.notify(STATUS_ID, statusNotification(f[1]));
                } else if (f[0].equals("N") && f.length >= 4) {
                    nm.notify(nextId++, eventNotification(f[1], f[2], f[3]));
                }
            }
        } finally {
            running = false;
            stopSelf();
        }
    }

    private PendingIntent openApp(String open, int code) {
        Intent intent = new Intent(this, VettActivity.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .putExtra(EXTRA_OPEN, open);
        return PendingIntent.getActivity(this, code, intent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private Notification statusNotification(String text) {
        Intent stop = new Intent(this, VettService.class).setAction(ACTION_DISCONNECT);
        PendingIntent stopIntent = PendingIntent.getService(this, 0, stop,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(this, STATUS)
                .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
                .setContentTitle("vett")
                .setContentText(text)
                .setOngoing(true)
                .setContentIntent(openApp("", 0))
                .addAction(new Notification.Action.Builder(null, "Disconnect", stopIntent).build())
                .build();
    }

    private Notification eventNotification(String open, String title, String body) {
        return new Notification.Builder(this, EVENTS)
                .setSmallIcon(android.R.drawable.stat_notify_more)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(new Notification.BigTextStyle().bigText(body))
                .setAutoCancel(true)
                .setContentIntent(openApp(open, nextId))
                .build();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
