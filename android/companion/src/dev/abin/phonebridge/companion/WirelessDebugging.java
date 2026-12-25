package dev.abin.phonebridge.companion;

import android.Manifest;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.Settings;

/** The user's choice, and Android's own Wireless debugging setting. */
final class WirelessDebugging {
    /** Settings.Global.ADB_WIFI_ENABLED, which the public SDK leaves out. */
    private static final String SETTING = "adb_wifi_enabled";
    private static final String WANTED = "wanted";

    private final Context context;

    WirelessDebugging(Context context) {
        this.context = context;
    }

    boolean isWanted() {
        return preferences().getBoolean(WANTED, false);
    }

    void setWanted(boolean wanted) {
        preferences().edit().putBoolean(WANTED, wanted).apply();
    }

    Status status() {
        boolean permitted = context.checkSelfPermission(Manifest.permission.WRITE_SECURE_SETTINGS)
                == PackageManager.PERMISSION_GRANTED;
        return Status.of(isWanted(), permitted,
                isSet(Settings.Global.DEVELOPMENT_SETTINGS_ENABLED), isSet(SETTING));
    }

    void turnOn() {
        Settings.Global.putInt(context.getContentResolver(), SETTING, 1);
    }

    static Uri settingUri() {
        return Settings.Global.getUriFor(SETTING);
    }

    private boolean isSet(String setting) {
        return Settings.Global.getInt(context.getContentResolver(), setting, 0) != 0;
    }

    private SharedPreferences preferences() {
        return context.getSharedPreferences("companion", Context.MODE_PRIVATE);
    }
}
