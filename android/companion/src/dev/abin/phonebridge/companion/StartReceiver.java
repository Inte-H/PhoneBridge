package dev.abin.phonebridge.companion;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Starts the keeper again after the phone restarts or the app is updated. */
public final class StartReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        if (new WirelessDebugging(context).isWanted()) {
            KeeperService.start(context);
        }
    }
}
