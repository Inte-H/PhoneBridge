package dev.abin.phonebridge.companion;

import android.Manifest;
import android.app.Activity;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;

public final class MainActivity extends Activity {
    private static final long REFRESH_MS = 1_000;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private WirelessDebugging debugging;
    private TextView status;
    private TextView command;
    private Status shown;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        debugging = new WirelessDebugging(this);

        int gap = Math.round(16 * getResources().getDisplayMetrics().density);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setPadding(gap, gap, gap, gap);

        Switch keepOn = new Switch(this);
        keepOn.setText(R.string.keep_on);
        keepOn.setTextSize(18);
        keepOn.setMinHeight(3 * gap);
        keepOn.setChecked(debugging.isWanted());
        keepOn.setOnCheckedChangeListener((view, wanted) -> choose(wanted));
        column.addView(keepOn);

        TextView about = text(gap);
        about.setText(R.string.about);
        column.addView(about);
        status = text(gap);
        column.addView(status);
        command = text(gap);
        command.setTypeface(android.graphics.Typeface.MONOSPACE);
        command.setTextIsSelectable(true);
        command.setText("adb shell pm grant " + getPackageName() + " " + Manifest.permission.WRITE_SECURE_SETTINGS);
        column.addView(command);

        LinearLayout root = new LinearLayout(this);
        root.setFitsSystemWindows(true);
        root.addView(column, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT));
        setContentView(root);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (debugging.isWanted()) {
            KeeperService.start(this);
        }
        refresh();
    }

    @Override
    protected void onPause() {
        handler.removeCallbacksAndMessages(null);
        super.onPause();
    }

    private void choose(boolean wanted) {
        debugging.setWanted(wanted);
        if (wanted) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 0);
            }
            KeeperService.start(this);
        } else {
            KeeperService.stop(this);
        }
        refresh();
    }

    private void refresh() {
        handler.removeCallbacksAndMessages(null);
        Status now = debugging.status();
        if (now == Status.READY && shown != now && shown != null) {
            KeeperService.start(this);
        }
        shown = now;
        status.setText(describe(now));
        command.setVisibility(now == Status.NEEDS_PERMISSION ? TextView.VISIBLE : TextView.GONE);
        handler.postDelayed(this::refresh, REFRESH_MS);
    }

    private static int describe(Status status) {
        switch (status) {
            case SWITCHED_OFF: return R.string.status_off;
            case NEEDS_PERMISSION: return R.string.status_permission;
            case NEEDS_DEVELOPER_OPTIONS: return R.string.status_developer;
            case ON: return R.string.status_on;
            default: return R.string.status_waiting;
        }
    }

    private TextView text(int gap) {
        TextView view = new TextView(this);
        view.setTextSize(15);
        view.setPadding(0, gap, 0, 0);
        return view;
    }
}
