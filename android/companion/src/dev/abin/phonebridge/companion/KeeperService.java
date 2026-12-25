package dev.abin.phonebridge.companion;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

/** Turns Wireless debugging on each time the phone joins Wi-Fi. */
public final class KeeperService extends Service {
    private static final String CHANNEL = "keeper";
    private static final int NOTIFICATION = 1;
    private static final long SETTLE_MS = 1_000;
    /** On a network not allowed yet, Android switches back off at once and asks. */
    private static final long ACCEPTED_MS = 1_000;
    /**
     * Android also turns the setting off when it notices the previous network
     * is gone, which can come after the new one is up.
     */
    private static final long RECHECK_MS = 5_000;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ConnectivityManager.NetworkCallback wifi = new ConnectivityManager.NetworkCallback() {
        @Override
        public void onAvailable(Network network) {
            turnOnSoon();
        }
    };
    private WirelessDebugging debugging;

    static void start(Context context) {
        context.startForegroundService(new Intent(context, KeeperService.class));
    }

    static void stop(Context context) {
        context.stopService(new Intent(context, KeeperService.class));
    }

    @Override
    public void onCreate() {
        super.onCreate();
        debugging = new WirelessDebugging(this);
        showNotification();
        NetworkRequest request = new NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                // Wi-Fi without internet still connects the phone and the Mac.
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .build();
        getSystemService(ConnectivityManager.class).registerNetworkCallback(request, wifi, handler);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        return START_STICKY;
    }

    @Override
    public void onDestroy() {
        getSystemService(ConnectivityManager.class).unregisterNetworkCallback(wifi);
        handler.removeCallbacksAndMessages(null);
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void turnOnSoon() {
        handler.removeCallbacksAndMessages(null);
        handler.postDelayed(this::turnOn, SETTLE_MS);
    }

    private void turnOn() {
        debugging.turnOnIfReady();
        handler.postDelayed(() -> {
            // Trying again while Android is asking would restart its prompt.
            if (debugging.status() == Status.ON) {
                handler.postDelayed(debugging::turnOnIfReady, RECHECK_MS);
            }
        }, ACCEPTED_MS);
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
