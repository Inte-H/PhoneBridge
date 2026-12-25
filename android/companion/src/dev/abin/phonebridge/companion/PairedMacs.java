package dev.abin.phonebridge.companion;

import android.content.Context;
import android.content.SharedPreferences;

import java.util.Map;
import java.util.TreeMap;

/** The Macs that may connect: certificate fingerprint to name. */
final class PairedMacs {
    private final SharedPreferences saved;

    PairedMacs(Context context) {
        saved = context.getSharedPreferences("macs", Context.MODE_PRIVATE);
    }

    boolean contains(String fingerprint) {
        return saved.contains(fingerprint);
    }

    void add(String fingerprint, String name) {
        saved.edit().putString(fingerprint, name).apply();
    }

    void remove(String fingerprint) {
        saved.edit().remove(fingerprint).apply();
    }

    Map<String, String> all() {
        Map<String, String> macs = new TreeMap<>();
        for (Map.Entry<String, ?> entry : saved.getAll().entrySet()) {
            macs.put(entry.getKey(), String.valueOf(entry.getValue()));
        }
        return macs;
    }
}
