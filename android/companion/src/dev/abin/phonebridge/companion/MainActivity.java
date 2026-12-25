package dev.abin.phonebridge.companion;

import android.Manifest;
import android.app.Activity;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.util.Map;
import java.util.function.Consumer;

public final class MainActivity extends Activity {
    private static final long REFRESH_MS = 1_000;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private WirelessDebugging debugging;
    private TextView status;
    private TextView command;
    private Status shown;
    private RootLink rootLink;
    private TextView rootStatus;
    private Button pair;
    private TextView code;
    private LinearLayout macs;
    private Map<String, String> shownMacs;

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        debugging = new WirelessDebugging(this);
        rootLink = RootLink.of(this);

        int gap = Math.round(16 * getResources().getDisplayMetrics().density);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setPadding(gap, gap, gap, gap);

        column.addView(toggle(gap, R.string.keep_on, debugging.isWanted(), debugging::setWanted));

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

        column.addView(toggle(gap, R.string.root_link, rootLink.isWanted(), rootLink::setWanted));
        TextView rootAbout = text(gap);
        rootAbout.setText(R.string.root_about);
        column.addView(rootAbout);
        rootStatus = text(gap);
        column.addView(rootStatus);
        pair = new Button(this);
        pair.setText(R.string.pair);
        pair.setOnClickListener(view -> {
            rootLink.openPairing();
            refresh();
        });
        column.addView(pair);
        code = text(gap);
        code.setTextSize(20);
        code.setTypeface(android.graphics.Typeface.MONOSPACE);
        code.setTextIsSelectable(true);
        column.addView(code);
        macs = new LinearLayout(this);
        macs.setOrientation(LinearLayout.VERTICAL);
        column.addView(macs);

        ScrollView root = new ScrollView(this);
        root.setFitsSystemWindows(true);
        root.addView(column);
        setContentView(root);
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Also checks again for root, which may have been granted meanwhile.
        KeeperService.follow(this);
        refresh();
    }

    @Override
    protected void onPause() {
        handler.removeCallbacksAndMessages(null);
        super.onPause();
    }

    private Switch toggle(int gap, int label, boolean on, Consumer<Boolean> save) {
        Switch toggle = new Switch(this);
        toggle.setText(label);
        toggle.setTextSize(18);
        toggle.setMinHeight(3 * gap);
        toggle.setChecked(on);
        toggle.setOnCheckedChangeListener((view, wanted) -> {
            save.accept(wanted);
            if (wanted && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 0);
            }
            KeeperService.follow(this);
            refresh();
        });
        return toggle;
    }

    private void refresh() {
        handler.removeCallbacksAndMessages(null);
        Status now = debugging.status();
        if (now == Status.READY && shown != now && shown != null) {
            KeeperService.follow(this);
        }
        shown = now;
        status.setText(describe(now));
        command.setVisibility(now == Status.NEEDS_PERMISSION ? TextView.VISIBLE : TextView.GONE);
        refreshRootLink();
        handler.postDelayed(this::refresh, REFRESH_MS);
    }

    private void refreshRootLink() {
        RootLink.State now = rootLink.state();
        rootStatus.setText(describe(now));
        String open = now == RootLink.State.LISTENING ? rootLink.pairingCode() : null;
        pair.setVisibility(now == RootLink.State.LISTENING && open == null ? View.VISIBLE : View.GONE);
        code.setVisibility(open == null ? View.GONE : View.VISIBLE);
        if (open != null && !open.contentEquals(code.getText())) {
            code.setText(open);
        }
        Map<String, String> paired = rootLink.pairedMacs();
        if (paired.equals(shownMacs)) {
            return;
        }
        shownMacs = paired;
        macs.removeAllViews();
        for (Map.Entry<String, String> mac : paired.entrySet()) {
            Button remove = new Button(this);
            remove.setText(getString(R.string.unpair, mac.getValue()));
            remove.setOnClickListener(view -> {
                rootLink.unpair(mac.getKey());
                refresh();
            });
            macs.addView(remove);
        }
    }

    private static int describe(RootLink.State state) {
        switch (state) {
            case OFF: return R.string.root_off;
            case NO_ROOT: return R.string.root_missing;
            case WAITING_FOR_WIFI: return R.string.root_no_wifi;
            case FAILED: return R.string.root_failed;
            default: return R.string.root_listening;
        }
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
