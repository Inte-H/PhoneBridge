package dev.abin.phonebridge.companion;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.database.ContentObserver;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;

/**
 * Keeps PhoneBridge's ways in open while on Wi-Fi: Wireless debugging, turned
 * on when the phone joins and again if it drops there, and the {@link RootLink}.
 */
public final class KeeperService extends Service {
    private static final String CHANNEL = "keeper";
    private static final int NOTIFICATION = 1;
    private static final long SETTLE_MS = 1_000;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ConnectivityManager.NetworkCallback wifi = new ConnectivityManager.NetworkCallback() {
        @Override
        public void onAvailable(Network network) {
            turnOnSoon();
        }

        @Override
        public void onLinkPropertiesChanged(Network network, LinkProperties properties) {
            rootLink.onWifi(network, properties);
        }

        @Override
        public void onLost(Network network) {
            rootLink.onWifiLost(network);
        }
    };
    private final ContentObserver setting = new ContentObserver(handler) {
        @Override
        public void onChange(boolean selfChange) {
            onSettingChanged();
        }
    };
    private final Runnable turnOn = this::turnOn;
    private final Drops drops = new Drops();
    /** Whether the last try was missing a permission or Developer options. */
    private boolean blocked;
    private boolean wasWanted;
    private WirelessDebugging debugging;
    private RootLink rootLink;

    static void follow(Context context) {
        Intent service = new Intent(context, KeeperService.class);
        if (new WirelessDebugging(context).isWanted() || RootLink.of(context).isWanted()) {
            context.startForegroundService(service);
        } else {
            context.stopService(service);
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        debugging = new WirelessDebugging(this);
        wasWanted = debugging.isWanted();
        rootLink = RootLink.of(this);
        showNotification();
        NetworkRequest request = new NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                // Wi-Fi without internet still connects the phone and the Mac.
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .build();
        getSystemService(ConnectivityManager.class).registerNetworkCallback(request, wifi, handler);
        drops.changed(debugging.isOn(), SystemClock.elapsedRealtime());
        for (Uri uri : WirelessDebugging.watchedSettings()) {
            getContentResolver().registerContentObserver(uri, false, setting);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        boolean wanted = debugging.isWanted();
        // Joining Wi-Fi may have passed while only the root link kept this service running.
        if (blocked || wanted && !wasWanted) {
            Status status = debugging.status();
            blocked = isBlocked(status);
            if (status == Status.READY) {
                turnOnSoon();
            }
        }
        wasWanted = wanted;
        if (rootLink.isWanted()) {
            rootLink.start();
        } else {
            rootLink.stop();
        }
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        getSystemService(ConnectivityManager.class).unregisterNetworkCallback(wifi);
        getContentResolver().unregisterContentObserver(setting);
        handler.removeCallbacksAndMessages(null);
        rootLink.stop();
        rootLink.forgetNetworks();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void turnOnSoon() {
        handler.removeCallbacks(turnOn);
        handler.postDelayed(turnOn, SETTLE_MS);
    }

    private void turnOn() {
        Status status = debugging.status();
        blocked = isBlocked(status);
        if (status == Status.READY) {
            debugging.turnOn();
        }
    }

    private void onSettingChanged() {
        Status status = debugging.status();
        boolean dropped = drops.changed(debugging.isOn(), SystemClock.elapsedRealtime());
        if (isBlocked(status)) {
            blocked = true;
        } else if (status == Status.ON) {
            blocked = false;
        } else if (status == Status.READY && (dropped || blocked)) {
            turnOnSoon();
        }
    }

    private static boolean isBlocked(Status status) {
        return status == Status.NEEDS_PERMISSION || status == Status.NEEDS_DEVELOPER_OPTIONS;
    }

    private void showNotification() {
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, getString(R.string.channel), NotificationManager.IMPORTANCE_MIN));
        PendingIntent open = PendingIntent.getActivity(this, 0,
                new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        Notification notification = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.icon)
                .setContentText(getString(R.string.notification))
                .setContentIntent(open)
                .setOngoing(true)
                .build();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
        } else {
            startForeground(NOTIFICATION, notification);
        }
    }
}
